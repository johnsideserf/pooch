//! Files through the app API (spike 9). Reading, cleaning, encrypting and
//! saving run on blocking threads, one chunk in memory at a time (pictures
//! up to [`MAX_PICTURE`] are the exception); the background task that owns
//! the session never waits for them.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pooch_core::CoreError;
use pooch_core::files::member::Which;
use pooch_core::member::AuthState;
use pooch_core::send::Target;
use pooch_files::FilesError;
use pooch_files::picture::{MAX_SIDE, MAX_THUMB_SIDE};
use pooch_files::stage::{MAX_PICTURE, MAY_INCLUDE_DETAILS, Options, Prepared, inspect, prepare};
use pooch_files::store::Reader;
use pooch_wire::file::{FileId, MAX_FILES};

use crate::convert::{parse_id, progress};
use crate::types::*;
use crate::{Actor, Community};

/// A download gives up after this long offline.
const OFFLINE_GRACE: Duration = Duration::from_secs(5);
/// ... or after this long connected without getting any further.
const STALLED: Duration = Duration::from_secs(60);

fn failed(e: FilesError) -> ClientError {
    CoreError::from(e).into()
}

/// Runs slow file work on a blocking thread.
pub(crate) async fn blocking<R: Send + 'static>(
    f: impl FnOnce() -> Result<R, FilesError> + Send + 'static,
) -> Result<R, ClientError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| ClientError::closed())?
        .map_err(failed)
}

/// The message a file belongs to: a whole message ID, or an outbox item.
fn target(m: &MessageRef) -> Result<Target, ClientError> {
    match m {
        MessageRef::Pending(i) => Ok(Target::Queued(*i)),
        MessageRef::Id(id) => parse_id(id).map(Target::Entry).ok_or_else(|| {
            ClientError::not_found(
                "That isn't a whole message ID.",
                "Use the ID the message came with.",
            )
        }),
    }
}

fn which(v: FileVersion) -> Which {
    match v {
        FileVersion::Full => Which::File,
        FileVersion::Preview => Which::Preview,
    }
}

/// Where a download is, for [`Community::wait_file`].
struct Step {
    progress: FileProgress,
    connected: bool,
    /// Still wanted (nobody stopped it, and its message wasn't deleted).
    wanted: bool,
}

impl Actor {
    fn kept(&self) -> KeptFiles {
        KeptFiles {
            used: self.s.core.kept_used(),
            limit: self.s.core.kept_limit(),
        }
    }

    fn step(&self, id: &FileId) -> Step {
        let core = &self.s.core;
        Step {
            progress: core.transfer(id).map(progress).unwrap_or_default(),
            connected: *core.auth() == AuthState::Ready && !self.s.is_offline(),
            wanted: core.fetching(id),
        }
    }
}

impl Community {
    /// The largest file this community takes, in bytes.
    pub async fn max_file(&self) -> Result<u64, ClientError> {
        self.call(|a| a.s.core.max_file()).await
    }

    /// Whether this community takes a file of `size` bytes, before any of
    /// it is read. Refuses an empty one and one over the limit.
    pub async fn check_size(&self, size: u64) -> Result<(), ClientError> {
        let max = self.max_file().await?;
        if size == 0 {
            return Err(failed(FilesError::Empty));
        }
        if size > max {
            return Err(failed(FilesError::TooBig { max }));
        }
        Ok(())
    }

    /// Looks at a file someone is about to attach: what it is (from its
    /// content), a preview, and what to tell them before they send it.
    /// Refuses one that's empty or too big.
    pub async fn check_file(&self, path: &Path, name: &str) -> Result<FileCheck, ClientError> {
        let max = self.max_file().await?;
        let (path, name) = (path.to_path_buf(), name.to_string());
        let i = blocking(move || {
            let size = std::fs::metadata(&path).map_or(0, |m| m.len());
            if size > max {
                return Err(FilesError::TooBig { max });
            }
            inspect(&path, &name)
        })
        .await?;
        Ok(FileCheck {
            name: i.name,
            kind: i.kind.words().into(),
            size: i.size,
            size_words: pooch_files::size_words(i.size),
            picture: i.preview.is_some(),
            cleanable: i.cleanable,
            warning: i.may_hide_details.then(|| MAY_INCLUDE_DETAILS.into()),
            preview: i.preview.map(|p| p.bytes),
        })
    }

    /// Posts a message with files. They are cleaned and encrypted here,
    /// then the message waits in the outbox while they upload; others see
    /// it once the server has all of them. The files can be changed or
    /// deleted as soon as this returns.
    pub async fn post_files(
        &self,
        channel: &str,
        msg: NewMessage,
        files: Vec<NewFile>,
    ) -> Result<OutboxEntry, ClientError> {
        if files.is_empty() {
            return self.post(channel, msg).await;
        }
        if files.len() > MAX_FILES {
            return Err(ClientError::new(
                "file.too_many",
                format!("A message can have at most {MAX_FILES} files."),
                "Send the rest in another message.",
            ));
        }
        let draft = self.draft(channel, msg).await?;
        let address = channel.to_string();
        let (dir, max) = self
            .try_call(move |a| {
                if a.private_talk(&address).is_some() {
                    return Err(ClientError::new(
                        "private.no_files",
                        "Files can't go into a private conversation yet.",
                        "Send the text alone, or use a channel for the file.",
                    ));
                }
                let log = a.resolve(&address)?;
                let core = &a.s.core;
                core.check_send_files(&log)?;
                Ok((core.files_dir().to_path_buf(), core.max_file()))
            })
            .await?;
        let ready = blocking(move || {
            files
                .iter()
                .map(|f| {
                    let options = Options {
                        keep_original: f.keep_original,
                        alt: f.alt.clone(),
                    };
                    prepare(&dir, &f.path, &f.name, max, &options)
                })
                .collect::<Result<Vec<Prepared>, _>>()
        })
        .await?;
        self.queue_files(channel, draft, ready).await
    }

    /// Starts downloading a file, or goes on with it; [`Event::File`]
    /// tells how it's going. `message` is a whole message ID or an outbox
    /// item, `index` as in [`FileInfo::index`].
    pub async fn fetch_file(
        &self,
        message: &MessageRef,
        index: usize,
        version: FileVersion,
    ) -> Result<FileProgress, ClientError> {
        let id = self.start(message, index, version).await?;
        Ok(self.call(move |a| a.step(&id)).await?.progress)
    }

    /// Stops a download. What has come so far is kept for next time.
    pub async fn stop_file(&self, message: &MessageRef, index: usize) -> Result<(), ClientError> {
        let t = target(message)?;
        self.try_call(move |a| {
            let id = a.s.core.attachment(t, index)?.id;
            a.s.core.stop_fetch(&id);
            Ok(())
        })
        .await
    }

    async fn start(
        &self,
        message: &MessageRef,
        index: usize,
        version: FileVersion,
    ) -> Result<FileId, ClientError> {
        let t = target(message)?;
        self.try_call(move |a| Ok(a.s.core.fetch(t, index, which(version))?))
            .await
    }

    /// Downloads a file if it isn't here yet, and waits for it. `on` is
    /// told how far it is. Gives up if the community can't be reached.
    pub async fn wait_file(
        &self,
        message: &MessageRef,
        index: usize,
        version: FileVersion,
        mut on: impl FnMut(&FileProgress),
    ) -> Result<(), ClientError> {
        let id = self.start(message, index, version).await?;
        let mut last = FileProgress::default();
        let mut moved = Instant::now();
        let mut seen_online = Instant::now();
        loop {
            let s = self.call(move |a| a.step(&id)).await?;
            if s.progress != last {
                last = s.progress;
                moved = Instant::now();
                on(&last);
            }
            if last.complete {
                return Ok(());
            }
            if let Some(why) = &last.failed {
                return Err(ClientError::new("file.failed", why.clone(), ""));
            }
            if !s.wanted {
                return Err(ClientError::new(
                    "file.stopped",
                    "The download was stopped.",
                    "What has already arrived is kept, unless its message was deleted.",
                ));
            }
            if s.connected {
                seen_online = Instant::now();
            }
            if seen_online.elapsed() > OFFLINE_GRACE || moved.elapsed() > STALLED {
                return Err(ClientError::new(
                    "file.offline",
                    "This file isn't on this device yet, and Pooch can't reach the community to get it.",
                    "Try again when you're connected. What has already arrived is kept.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn reader(
        &self,
        message: &MessageRef,
        index: usize,
        version: FileVersion,
    ) -> Result<Reader, ClientError> {
        let t = target(message)?;
        self.try_call(move |a| {
            let r = a.s.core.open_file(t, index, which(version))?;
            a.s.core.file_opened(t, index, which(version));
            Ok(r)
        })
        .await
    }

    /// Downloads a file if needed and opens it. It could be cleared away
    /// between the two ([`Community::clear_files`]): then once more.
    async fn get(
        &self,
        message: &MessageRef,
        index: usize,
        version: FileVersion,
        mut on: impl FnMut(&FileProgress),
    ) -> Result<Reader, ClientError> {
        self.wait_file(message, index, version, &mut on).await?;
        match self.reader(message, index, version).await {
            Err(_) => {
                self.wait_file(message, index, version, &mut on).await?;
                self.reader(message, index, version).await
            }
            ok => ok,
        }
    }

    /// How much the files kept on this device take, and may take.
    pub async fn kept_files(&self) -> Result<KeptFiles, ClientError> {
        self.call(|a| a.kept()).await
    }

    /// Sets how much they may take, in bytes (at least 100 MB). Those not
    /// opened for longest are removed at once if it is too much.
    pub async fn set_kept_limit(&self, bytes: u64) -> Result<KeptFiles, ClientError> {
        self.try_call(move |a| {
            a.s.core.set_kept_limit(bytes)?;
            Ok(a.kept())
        })
        .await
    }

    /// Removes the files kept on this device, except those being sent,
    /// downloaded or read right now. They can be downloaded again as long
    /// as the community has them.
    pub async fn clear_files(&self) -> Result<KeptFiles, ClientError> {
        self.call(|a| {
            a.s.core.clear_files();
            a.kept()
        })
        .await
    }

    /// A picture to show, downloaded if needed. Whatever the message says,
    /// the bytes are checked here: one of the four picture types by
    /// content, with a reasonable size. Anything else is refused.
    pub async fn picture(
        &self,
        message: &MessageRef,
        index: usize,
        version: FileVersion,
    ) -> Result<Picture, ClientError> {
        let mut r = self.get(message, index, version, |_| {}).await?;
        let (max, side) = match version {
            FileVersion::Full => (MAX_PICTURE, MAX_SIDE),
            FileVersion::Preview => (pooch_wire::file::MAX_THUMB, MAX_THUMB_SIDE),
        };
        let checked = blocking(move || {
            let bytes = r.read_all(max)?;
            let kind = pooch_files::picture::check(&bytes, side);
            Ok(kind.map(|k| Picture {
                mime: k.mime(),
                bytes,
            }))
        })
        .await?;
        checked.ok_or_else(|| {
            ClientError::new(
                "file.not_a_picture",
                "Pooch can't show this file as a picture.",
                "You can still save it.",
            )
        })
    }

    /// Saves a file into `folder` (downloading it first if needed) and
    /// returns where it went. Never overwrites, never opens it. `on` is
    /// told how far the download is.
    pub async fn save_file(
        &self,
        message: &MessageRef,
        index: usize,
        folder: &Path,
        on: impl FnMut(&FileProgress),
    ) -> Result<PathBuf, ClientError> {
        let t = target(message)?;
        let name = self
            .try_call(move |a| Ok(a.s.core.attachment(t, index)?.name))
            .await?;
        let mut r = self.get(message, index, FileVersion::Full, on).await?;
        let folder = folder.to_path_buf();
        blocking(move || pooch_files::save::save(&mut r, &folder, &name, &mut |_| {})).await
    }
}
