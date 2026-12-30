//! Files between the window and the core (spike 9).
//!
//! **Attaching.** The window has no access to the disk: it reads a picked,
//! pasted or dropped file in slices and hands each one over
//! ([`Attaching`]), which collects them in a private folder inside
//! Pooch's data folder. No whole file is ever in memory on either side.
//! The copy goes as soon as the message is queued or the file is taken
//! out, and whatever a crash left behind goes at the next start.
//!
//! **Showing.** Pictures reach the window through one URI scheme,
//! [`SCHEME`], that answers only
//! `/<community>/<message>/<number>/<full|preview>` for a community that
//! is open. `pooch-client` checks the content before it hands over any
//! bytes, and the type sent is the one found there. It serves nothing but
//! the four picture types.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pooch_client::{FileVersion, MessageRef};
use tauri::http::{Method, Response, StatusCode, header};

use crate::backend::Backend;
use crate::error::UiError;

/// The URI scheme pictures come through. The content security policy
/// names it (on Windows as `http://pooch-file.localhost`, which is how the
/// webview there sees it).
pub const SCHEME: &str = "pooch-file";
/// The most bytes in one slice from the window.
pub const MAX_SLICE: usize = 4 * 1024 * 1024;
/// The most files being attached at once, over all drafts.
const MAX_ATTACHED: usize = 60;

/// One file on its way from the window.
#[derive(Debug)]
struct Slot {
    path: PathBuf,
    name: String,
    size: u64,
    got: u64,
    file: Option<std::fs::File>,
    preview: Option<Vec<u8>>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // Windows can't remove an open file.
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Files the window is attaching.
#[derive(Debug)]
pub struct Attaching {
    dir: PathBuf,
    slots: Mutex<Slots>,
}

#[derive(Debug, Default)]
struct Slots {
    /// How many there have been.
    count: u64,
    /// By handle.
    all: HashMap<String, Arc<Mutex<Slot>>>,
}

/// A file that has arrived in full.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrived {
    /// Where it is.
    pub path: PathBuf,
    /// The name it came with (not cleaned yet).
    pub name: String,
}

impl Attaching {
    /// Uses (and empties) a folder inside `data`.
    pub fn new(data: &Path) -> Attaching {
        let dir = data.join("attaching");
        let _ = std::fs::remove_dir_all(&dir);
        Attaching {
            dir,
            slots: Mutex::default(),
        }
    }

    /// Makes room for a file of `size` bytes; returns the handle the
    /// window uses for it.
    pub fn start(&self, name: &str, size: u64) -> Result<String, UiError> {
        let mut s = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if s.all.len() >= MAX_ATTACHED {
            return Err(UiError::too_many_attached());
        }
        s.count += 1;
        let id = format!("{}-{}", std::process::id(), s.count);
        pooch_store::files::create_dir_private(&self.dir).map_err(|_| UiError::attach_disk())?;
        let path = self.dir.join(&id);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| UiError::attach_disk())?;
        let slot = Slot {
            path,
            name: name.into(),
            size,
            got: 0,
            file: Some(file),
            preview: None,
        };
        s.all.insert(id.clone(), Arc::new(Mutex::new(slot)));
        Ok(id)
    }

    fn slot(&self, id: &str) -> Result<Arc<Mutex<Slot>>, UiError> {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .all
            .get(id)
            .cloned()
            .ok_or_else(UiError::not_attached)
    }

    /// Adds the next slice. Slices come in order and add up to the size
    /// given at the start, no more.
    pub fn add(&self, id: &str, offset: u64, bytes: &[u8]) -> Result<(), UiError> {
        let slot = self.slot(id)?;
        let mut s = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let got = s.got.saturating_add(bytes.len() as u64);
        if bytes.len() > MAX_SLICE || offset != s.got || got > s.size {
            return Err(UiError::file_changed());
        }
        let file = s.file.as_mut().ok_or_else(UiError::file_changed)?;
        file.write_all(bytes).map_err(|_| UiError::attach_disk())?;
        s.got = got;
        if got == s.size {
            s.file = None;
        }
        Ok(())
    }

    /// The file, once all of it is here.
    pub fn arrived(&self, id: &str) -> Result<Arrived, UiError> {
        let slot = self.slot(id)?;
        let mut s = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if s.got != s.size {
            return Err(UiError::file_changed());
        }
        // (An empty file never got a slice that closed it.)
        s.file = None;
        Ok(Arrived {
            path: s.path.clone(),
            name: s.name.clone(),
        })
    }

    /// Keeps the preview made for a file.
    pub fn set_preview(&self, id: &str, preview: Option<Vec<u8>>) -> Result<(), UiError> {
        let slot = self.slot(id)?;
        slot.lock().unwrap_or_else(PoisonError::into_inner).preview = preview;
        Ok(())
    }

    /// The preview made for a file.
    pub fn preview(&self, id: &str) -> Result<Vec<u8>, UiError> {
        let slot = self.slot(id)?;
        let s = slot.lock().unwrap_or_else(PoisonError::into_inner);
        s.preview.clone().ok_or_else(UiError::not_attached)
    }

    /// Lets go of a file and its copy.
    pub fn remove(&self, id: &str) {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .all
            .remove(id);
    }
}

/// What a picture address asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    /// The community.
    pub community: String,
    /// The message.
    pub message: MessageRef,
    /// Which of its files, from 0.
    pub index: usize,
    /// The picture or its preview.
    pub version: FileVersion,
}

fn is_id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Reads `/<community>/<message>/<number>/<full|preview>`; a message still
/// in the outbox is `pending-<item>`. Anything else is `None`.
pub fn parse(path: &str) -> Option<Asked> {
    let parts: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let [community, message, index, version] = parts.as_slice() else {
        return None;
    };
    let number = |s: &str| -> Option<u64> {
        let plain = !s.is_empty() && s.len() <= 18 && s.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| s.parse().ok()).flatten()
    };
    Some(Asked {
        community: is_id(community).then(|| community.to_string())?,
        message: match message.strip_prefix("pending-") {
            Some(item) => MessageRef::Pending(number(item)?),
            None => MessageRef::Id(is_id(message).then(|| message.to_string())?),
        },
        index: usize::try_from(number(index)?).ok()?,
        version: match *version {
            "full" => FileVersion::Full,
            "preview" => FileVersion::Preview,
            _ => return None,
        },
    })
}

/// An empty answer.
pub(crate) fn nothing(status: StatusCode) -> Response<Vec<u8>> {
    let mut r = Response::new(Vec::new());
    *r.status_mut() = status;
    r
}

/// Answers a request for a picture, downloading it first if needed.
pub async fn answer(backend: &Backend, method: &Method, path: &str) -> Response<Vec<u8>> {
    if method != Method::GET {
        return nothing(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Some(asked) = parse(path) else {
        return nothing(StatusCode::NOT_FOUND);
    };
    let Ok(p) = backend.picture(&asked).await else {
        return nothing(StatusCode::NOT_FOUND);
    };
    Response::builder()
        .header(header::CONTENT_TYPE, p.mime)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'")
        .body(p.bytes)
        .unwrap_or_else(|_| nothing(StatusCode::INTERNAL_SERVER_ERROR))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_picture_addresses_are_understood() {
        let (c, m) = ("a".repeat(64), "0b".repeat(32));
        assert_eq!(
            parse(&format!("/{c}/{m}/3/preview")),
            Some(Asked {
                community: c.clone(),
                message: MessageRef::Id(m.clone()),
                index: 3,
                version: FileVersion::Preview,
            })
        );
        assert_eq!(
            parse(&format!("/{c}/pending-12/0/full")).unwrap().message,
            MessageRef::Pending(12)
        );
        for bad in [
            String::new(),
            "/".into(),
            format!("/{c}/{m}/0"),
            format!("/{c}/{m}/0/full/"),
            format!("/{c}/{m}/0/other"),
            format!("/{c}/{m}/-1/full"),
            format!("/{c}/{m}/+1/full"),
            format!("/{c}/{m}//full"),
            format!("/{c}/{}/0/full", &m[..8]),
            format!("/{}/{m}/0/full", c.to_uppercase()),
            format!("/{c}/../0/full"),
            format!("/{c}/%2e%2e/0/full"),
            format!("/{c}/pending-/0/full"),
            format!("/{c}/pending-99999999999999999999/0/full"),
            format!("{c}/{m}/0/full"),
        ] {
            assert_eq!(parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn slices_add_up_to_the_file_and_nothing_more() {
        let d = tempfile::tempdir().unwrap();
        let a = Attaching::new(d.path());
        let id = a.start("cat.png", 6).unwrap();
        a.add(&id, 0, b"abc").unwrap();
        assert_eq!(a.arrived(&id).unwrap_err().code, "app.file_changed");
        // Out of order, twice, or too much.
        assert!(a.add(&id, 0, b"abc").is_err());
        assert!(a.add(&id, 4, b"f").is_err());
        assert!(a.add(&id, 3, b"defg").is_err());
        a.add(&id, 3, b"def").unwrap();
        let f = a.arrived(&id).unwrap();
        assert_eq!(f.name, "cat.png");
        assert_eq!(std::fs::read(&f.path).unwrap(), b"abcdef");
        // Taken out: the copy goes too.
        a.remove(&id);
        assert!(!f.path.exists());
        assert_eq!(a.arrived(&id).unwrap_err().code, "app.not_attached");
        // What a crash left goes at the next start.
        let id = a.start("x", 1).unwrap();
        a.add(&id, 0, b"x").unwrap();
        let left = a.arrived(&id).unwrap().path;
        std::mem::forget(a);
        let _ = Attaching::new(d.path());
        assert!(!left.exists());
    }

    #[test]
    fn there_is_an_end_to_attaching() {
        let d = tempfile::tempdir().unwrap();
        let a = Attaching::new(d.path());
        for _ in 0..MAX_ATTACHED {
            a.start("x", 1).unwrap();
        }
        assert_eq!(a.start("x", 1).unwrap_err().code, "app.too_many_attached");
    }
}
