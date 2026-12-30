//! `pooch-desktop --self-test [DIR]`: the app's Rust side, run for real
//! without a window.
//!
//! Two app sessions, each with its own data folder (under `DIR`, or a
//! fresh temporary folder that is removed afterwards), talk over real
//! networking on this computer only:
//!
//! 1. the first starts a community, which hosts itself;
//! 2. it posts in #general and waits for the community to confirm;
//! 3. there is no invite link before it has saved its recovery code; then
//!    it makes a single-use one (spike 17);
//! 4. the second joins from the link (as "Bea"; the first is "Ana");
//! 5. each sees the other's chosen name, and both online (spike 7);
//!    "appear offline" hides the guest, and switching it off shows them;
//! 6. the guest posts back and the first sees it on its event stream;
//! 7. the first sends a picture, attached in slices as the window does it;
//!    the second saves it, and the bytes are the same; the second's
//!    picture address answers with the preview (spike 9);
//! 8. the second finds a message by a word, and the picture by its name,
//!    goes to the message in its place, clears its downloaded files and
//!    gets the picture again; closing asks while files wait to be sent
//!    (spike 11);
//! 9. the second starts a thread and writes in it while offline; back
//!    online, the first makes it a task and both agree on it (spike 12);
//! 10. the first mentions the second while it is away: back, that comes as
//!     something missed, before anything new; it and the task are listed as
//!     for the second, and a click on a notification leads to its place
//!     (spike 13; no notification is shown);
//! 11. the second saves its recovery code as a file. A third, with an empty
//!     folder, gets back in as Bea with that file; the second is signed
//!     out, the third saves its new code and undoes a change (spike 17);
//! 12. the first removes Bea, whose app is told, keeps its messages
//!     and can't post; a new invite lets it back in; then it is banned, its
//!     messages are deleted and no invite works any more (spike 10);
//! 13. all close cleanly.
//!
//! This is what a built app does behind its window, so it checks the
//! built binary where no display is available (CI, headless machines).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pooch_client::{
    CleanUpState, CodeStanding, ConnectionStatus, DeleteWindow, EndedHow, Event, ForYouKind,
    LinksOff, MessageRef, NewMessage, OutboxStatus, SearchQuery, TaskUpdate, Typed, UndoState,
};

use crate::backend::{AttachedFile, Backend, Sink, UiEvent};
use crate::notices::Place;
use crate::recovering::Begun;

/// A PNG that doesn't compress, so it takes many pieces to send.
fn test_picture() -> Result<Vec<u8>, String> {
    let mut x = 0x2545_f491_u32;
    let picture = image::RgbImage::from_fn(480, 360, |_, _| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let [r, g, b, _] = x.to_le_bytes();
        image::Rgb([r, g, b])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| format!("couldn't make a picture: {e}"))?;
    Ok(out.into_inner())
}

/// Sends a picture from `a` and receives it in `b`; returns what to say.
async fn picture_step(a: &Backend, b: &Backend, id: &str, dir: &Path) -> Result<String, String> {
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);
    let general = |list: Vec<pooch_client::ChannelInfo>| {
        list.into_iter()
            .find(|c| c.label == "#general")
            .map(|c| c.id)
            .ok_or("there is no #general")
    };
    let picture = test_picture()?;
    let started = Instant::now();
    let attach = a
        .attach_start(id, "self test.png", picture.len() as u64)
        .await
        .map_err(err)?;
    let mut offset = 0;
    for slice in picture.chunks(200_000) {
        a.attach_data(&attach, offset, slice.to_vec())
            .await
            .map_err(err)?;
        offset += slice.len() as u64;
    }
    let check = a.attach_check(id, &attach).await.map_err(err)?;
    if !check.picture || check.warning.is_some() {
        return Err(format!("the picture wasn't recognised: {check:?}"));
    }
    let ch = general(a.channels(id).await.map_err(err)?)?;
    let files = vec![AttachedFile {
        attach,
        keep_original: false,
        alt: Some("coloured noise".into()),
    }];
    let msg = NewMessage {
        text: "a picture".into(),
        ..NewMessage::default()
    };
    a.post_files(id, &ch, msg, files).await.map_err(err)?;

    let ch = general(b.channels(id).await.map_err(err)?)?;
    let got = until("the picture to arrive", async || {
        let page = b.messages(id, &ch, None, 50).await.ok()?;
        page.messages.into_iter().find(|m| m.files.len() == 1)
    })
    .await?;
    let message = pooch_client::MessageRef::Id(got.id.clone());
    let saved = dir.join("saved");
    std::fs::create_dir_all(&saved).map_err(|e| format!("couldn't make a folder: {e}"))?;
    let s = b.save_file(id, &message, 0, &saved).await.map_err(err)?;
    let bytes = std::fs::read(saved.join(&s.name)).map_err(|e| format!("not saved: {e}"))?;
    if bytes != picture {
        return Err("the picture that arrived isn't the one that was sent".into());
    }
    let shown = crate::files::answer(
        b,
        &tauri::http::Method::GET,
        &format!("/{id}/{}/0/preview", got.id),
    )
    .await;
    if shown.status() != tauri::http::StatusCode::OK || shown.body().is_empty() {
        return Err(format!("the preview didn't show: {}", shown.status()));
    }
    Ok(format!(
        "sent a {} KB picture; the second app saved it as \"{}\" with the same bytes, and shows its preview, in {:.1} s",
        picture.len() / 1024,
        s.name,
        started.elapsed().as_secs_f32()
    ))
}

/// `b` searches, goes to what it found, and lets go of downloaded files.
async fn search_step(b: &Backend, id: &str, dir: &Path, seen_b: &Seen) -> Result<String, String> {
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);
    let started = Instant::now();
    let query = |text: &str| SearchQuery {
        text: text.into(),
        limit: 10,
        ..SearchQuery::default()
    };
    let page = b.search(id, &query("HÉLLO self")).await.map_err(err)?;
    let [hit] = page.hits.as_slice() else {
        return Err(format!("the search found the wrong thing: {page:?}"));
    };
    if !hit.text.iter().any(|p| p.hit && p.text == "hello") {
        return Err(format!("the words aren't marked: {:?}", hit.text));
    }
    let near = b
        .messages_near(id, &hit.channel.id, &hit.id, false, 5)
        .await
        .map_err(err)?;
    if !near.messages.iter().any(|m| m.id == hit.id) {
        return Err("the message isn't where the search said".into());
    }
    let nothing = b.search(id, &query("xylophone")).await.map_err(err)?;
    if !nothing.searched || nothing.found != 0 {
        return Err(format!("found a xylophone: {nothing:?}"));
    }

    let page = b
        .search(id, &query("has:file \"self test\""))
        .await
        .map_err(err)?;
    let [picture] = page.hits.as_slice() else {
        return Err(format!("the picture wasn't found: {page:?}"));
    };
    let kept = b.kept_files(id).await.map_err(err)?;
    let cleared = b.clear_files(id).await.map_err(err)?;
    if kept.used == 0 || cleared.used != 0 {
        return Err(format!("clearing went wrong: {kept:?}, then {cleared:?}"));
    }
    let message = pooch_client::MessageRef::Id(picture.id.clone());
    b.save_file(id, &message, 0, &dir.join("saved"))
        .await
        .map_err(err)?;

    if b.ask_before_closing() {
        return Err("closing asked for no reason".into());
    }
    b.set_unsent(true);
    if !b.ask_before_closing() || !seen_any(seen_b, |e| *e == UiEvent::Closing) {
        return Err("closing didn't ask about files that weren't sent".into());
    }
    b.set_unsent(false);
    Ok(format!(
        "search: the second app found a message by its words and a picture by its name, cleared {} KB of downloaded files and got the picture again, in {:.1} s",
        kept.used / 1024,
        started.elapsed().as_secs_f32()
    ))
}

/// `b` starts a thread and writes in it while offline; back online, `a`
/// makes it a task with somebody and a day, and both see the same.
async fn thread_step(
    a: &Backend,
    b: &Backend,
    id: &str,
    bea: &str,
    seen_a: &Seen,
) -> Result<String, String> {
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);
    let started = Instant::now();
    let general = b
        .channels(id)
        .await
        .map_err(err)?
        .into_iter()
        .find(|c| c.label == "#general")
        .ok_or("there is no #general")?
        .id;
    let page = b.messages(id, &general, None, 50).await.map_err(err)?;
    let root = page.messages.first().ok_or("#general is empty")?.id.clone();
    let title = "Plans for the self-test";

    b.set_offline(id, true).await.map_err(err)?;
    let t = b
        .start_thread(id, &general, MessageRef::Id(root), title)
        .await
        .map_err(err)?
        .thread;
    let said = NewMessage {
        text: "written before the thread was sent".into(),
        ..NewMessage::default()
    };
    b.post(id, &t.id, said).await.map_err(err)?;
    if !t.waiting || t.task.is_some() {
        return Err(format!("the new thread isn't a plain waiting one: {t:?}"));
    }
    b.set_offline(id, false).await.map_err(err)?;
    let there = until("the thread and what is in it to arrive", async || {
        let all = a.threads(id, &general).await.ok()?;
        all.into_iter().find(|t| t.title == title && t.replies == 1)
    })
    .await?;

    let change = TaskUpdate {
        status: Some("in progress".into()),
        assignee: Some(bea.into()),
        due: Some("2027-01-05".into()),
    };
    a.update_task(id, &there.id, change).await.map_err(err)?;
    let task = until("the task to arrive", async || {
        // By the ID it had before it was sent, as an open window has it.
        let page = b.messages(id, &t.id, None, 50).await.ok()?;
        page.thread?.task
    })
    .await?;
    if task.status != "in progress"
        || task.due.as_deref() != Some("2027-01-05")
        || task.assignee.map(|p| p.id).as_deref() != Some(bea)
    {
        return Err("the task isn't as it was set".into());
    }
    let told = seen_any(
        seen_a,
        |e| matches!(e, UiEvent::Community { event, .. } if matches!(&**event, Event::Thread { thread } if thread.title == title)),
    );
    if !told {
        return Err("the first app wasn't told about the thread".into());
    }
    Ok(format!(
        "threads: one started and written in offline arrived whole; made a task with a person and a day, and both apps agree, in {:.1} s",
        started.elapsed().as_secs_f32()
    ))
}

/// Waits until `b` says that its time in the community ended like this.
async fn ended(b: &Backend, id: &str, want: EndedHow) -> Result<(), String> {
    until("the second app to hear that it's out", async || {
        match b.connection(id).await.ok()? {
            ConnectionStatus::Ended { how, .. } if how == want => Some(()),
            _ => None,
        }
    })
    .await
}

/// `a` mentions `b` while `b` is away and makes a thread it is in a task:
/// `b` hears of what it missed first, then that this was all, and has both
/// in its "For you" list. Then where a click on a notification leads.
async fn notice_step(
    a: &Backend,
    b: &Backend,
    id: &str,
    bea: &str,
    seen_b: &Seen,
) -> Result<String, String> {
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);
    let started = Instant::now();
    let general = b
        .channels(id)
        .await
        .map_err(err)?
        .into_iter()
        .find(|c| c.label == "#general")
        .ok_or("there is no #general")?
        .id;
    let text = "for the one who was away";
    b.set_offline(id, true).await.map_err(err)?;
    // Only what comes from here on counts.
    if let Ok(mut seen) = seen_b.lock() {
        seen.clear();
    }
    let m = NewMessage {
        text: text.into(),
        mentions: vec![bea.into()],
        ..NewMessage::default()
    };
    a.post(id, &general, m).await.map_err(err)?;
    until("the mention to be sent", async || {
        let page = a.messages(id, &general, None, 50).await.ok()?;
        page.messages.into_iter().find(|m| m.text == text)
    })
    .await?;
    b.set_offline(id, false).await.map_err(err)?;
    let order = until("the second app to have caught up", async || {
        let seen = seen_b.lock().ok()?;
        let at = |f: &dyn Fn(&Event) -> bool| {
            seen.iter()
                .position(|e| matches!(e, UiEvent::Community { event, .. } if f(event)))
        };
        let done = at(&|e| *e == Event::CaughtUp)?;
        Some((
            at(&|e| matches!(e, Event::Message { message, .. } if message.text == text)),
            done,
        ))
    })
    .await?;
    if order.0.is_none_or(|told| told > order.1) {
        return Err("a missed message wasn't told about before the end of the missed ones".into());
    }
    let list = b.for_you(id, 50).await.map_err(err)?;
    for kind in [ForYouKind::Mention, ForYouKind::Task] {
        if !list.iter().any(|f| f.kind == kind) {
            return Err(format!("no {kind:?} in the list for the second app"));
        }
    }
    let place = Place {
        community: Some(id.into()),
        channel: Some(general),
        message: None,
    };
    let n = b.add_notice(place.clone());
    b.open_notice(n);
    if !seen_any(
        seen_b,
        |e| matches!(e, UiEvent::Open { place: p } if *p == place),
    ) {
        return Err("a click on a notification led nowhere".into());
    }
    Ok(format!(
        "notifications: what was missed came before what is new, a mention and a task are listed, and a click leads to its place, in {:.1} s",
        started.elapsed().as_secs_f32()
    ))
}

/// Saves the recovery code that waits in `b`: gives back the two parts of
/// it that are asked for.
async fn save_code(b: &Backend, id: &str) -> Result<(), String> {
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);
    let c = b.community(id).await.map_err(err)?;
    let sheet = c.code_sheet().await.map_err(|e| e.message)?;
    let answers = sheet
        .ask
        .map(|n| (n, sheet.code.group(n).to_string().into()));
    let info = b.confirm_code(id, answers.into()).await.map_err(err)?;
    if info.status != CodeStanding::Saved || !info.heard {
        return Err(format!("the code isn't saved: {info:?}"));
    }
    Ok(())
}

/// The guest saves their code as a file and changes their name. Then their
/// computer is gone: another one, with an empty folder, gets back in with
/// what is in the file, gets a new code, and undoes the change. Returns that
/// computer.
async fn recovery_step(
    a: &Backend,
    b: Backend,
    id: &str,
    bea: &str,
    dir: &Path,
) -> Result<(Backend, String), String> {
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);
    let started = Instant::now();
    let folder = dir.join("usb-stick");
    std::fs::create_dir_all(&folder).map_err(|e| format!("couldn't make a folder: {e}"))?;
    let file = b.save_code_sheet(id, &folder).await.map_err(err)?;
    let sheet = std::fs::read_to_string(folder.join(&file.name))
        .map_err(|e| format!("the code isn't in a file: {e}"))?;
    save_code(&b, id).await?;
    let code = Typed::from(sheet.lines().nth(1).unwrap_or_default().to_string());
    let address = sheet.lines().find(|l| l.starts_with("pooch-at:"));
    let address = address.ok_or("the file has no address")?;

    let name = async |want: &str| {
        until("the owner to see the name", async || {
            let all = a.members(id).await.ok()?;
            all.iter()
                .any(|m| m.person.id == bea && m.profile_name.as_deref() == Some(want))
                .then_some(())
        })
        .await
    };
    b.set_profile(id, "Mallory", None).await.map_err(err)?;
    name("Mallory").await?;

    let new = Backend::new(Some(&dir.join("new-computer")), true, Arc::new(|_| {}));
    let new = new.map_err(err)?;
    match new.recover_begin(address, &code).await.map_err(err)? {
        Begun::Ready { outlook } if outlook.devices.len() == 1 => {}
        other => return Err(format!("the code found something else: {other:?}")),
    }
    let back = new.recover_finish().await.map_err(err)?;
    if back.me.person.id != bea {
        return Err("the code brought back somebody else".into());
    }
    ended(&b, id, EndedHow::Recovered).await?;
    b.shutdown().await;
    save_code(&new, id).await?;
    let again = new.recover_begin(address, &code).await;
    if !matches!(&again, Err(e) if e.code.starts_with("recovery.")) {
        return Err(format!("a used code wasn't refused: {again:?}"));
    }

    let changes = new.my_changes(id).await.map_err(err)?;
    let renamed = changes
        .iter()
        .find(|c| c.undo == UndoState::Can)
        .ok_or_else(|| format!("nothing to undo: {changes:?}"))?;
    new.undo_change(id, &renamed.change.id).await.map_err(err)?;
    name("Bea").await?;
    until("#general to be ready on the new computer", async || {
        let all = new.channels(id).await.ok()?;
        all.iter()
            .any(|c| c.label == "#general" && c.keys_ready)
            .then_some(())
    })
    .await?;
    let words = format!(
        "recovery: the guest's computer was lost, and an empty one got back in with the code from the file; the old one was signed out, the used code refused, a new one saved, and one of {} changes undone, in {:.1} s",
        changes.len(),
        started.elapsed().as_secs_f32()
    );
    Ok((new, words))
}

/// `a` (the owner) removes `b`'s person, lets them back in, and bans them.
async fn moderation_step(
    a: &Backend,
    b: &Backend,
    id: &str,
    bea: &str,
    seen_a: &Seen,
) -> Result<String, String> {
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);
    let started = Instant::now();
    let refused = |r: Result<(), crate::error::UiError>, code: &str| match r {
        Err(e) if e.code == code => Ok(()),
        other => Err(format!("expected {code}, got {other:?}")),
    };
    let text = |t: &str| NewMessage {
        text: t.into(),
        ..NewMessage::default()
    };

    // Removed: told so, still reads, can't post.
    let old = a.create_invite(id, 1, None).await.map_err(err)?.link;
    a.remove_member(id, bea, false).await.map_err(err)?;
    ended(b, id, EndedHow::Removed).await?;
    let general = b
        .channels(id)
        .await
        .map_err(err)?
        .into_iter()
        .find(|c| c.label == "#general")
        .ok_or("the second app lost #general")?
        .id;
    let page = b.messages(id, &general, None, 50).await.map_err(err)?;
    if !page
        .messages
        .iter()
        .any(|m| m.text == "hello from the self-test")
    {
        return Err("the second app lost its history when it was removed".into());
    }
    let post = b.post(id, &general, text("still here?")).await;
    refused(post.map(drop), "member.removed")?;

    // The link from before is no use; a new one is.
    refused(b.rejoin(id, &old).await.map(drop), "invite.before_removal")?;
    let new = a.create_invite(id, 1, None).await.map_err(err)?.link;
    b.join(&new, None).await.map_err(err)?;
    until("the second app to be able to post again", async || {
        let list = b.channels(id).await.ok()?;
        list.iter()
            .any(|c| c.id == general && c.keys_ready)
            .then_some(())
    })
    .await?;
    b.post(id, &general, text("buy now")).await.map_err(err)?;
    until("its message to arrive", async || {
        let page = a.messages(id, &general, None, 50).await.ok()?;
        page.messages
            .iter()
            .any(|m| m.text == "buy now")
            .then_some(())
    })
    .await?;

    // Banned, with a clean-up, and the links turned off.
    a.ban_member(id, bea, Some(DeleteWindow::Hour), true)
        .await
        .map_err(err)?;
    ended(b, id, EndedHow::Banned).await?;
    until("the links and the messages to go", async || {
        let links = seen_any(seen_a, |e| matches!(e, UiEvent::Community { event, .. } if matches!(&**event, Event::LinksOff { links: LinksOff::Done { .. } })));
        let clean = seen_any(seen_a, |e| matches!(e, UiEvent::Community { event, .. } if matches!(&**event, Event::CleanUp { clean_up } if clean_up.state == CleanUpState::Finished && clean_up.done > 0)));
        (links && clean).then_some(())
    })
    .await?;
    let page = a.messages(id, &general, None, 50).await.map_err(err)?;
    let removed = page
        .messages
        .iter()
        .filter(|m| m.author.id == bea && m.removed_by.is_some())
        .count();
    if page
        .messages
        .iter()
        .any(|m| m.author.id == bea && !m.deleted)
    {
        return Err("a banned person's message is still there".into());
    }
    let newest = a.create_invite(id, 1, None).await.map_err(err)?.link;
    refused(b.rejoin(id, &newest).await.map(drop), "member.banned")?;
    let banned = a.banned(id).await.map_err(err)?;
    let lines = a.moderation_log(id).await.map_err(err)?.len();
    if banned.len() != 1 || lines < 3 {
        return Err(format!("{} banned, {lines} lines in the log", banned.len()));
    }
    Ok(format!(
        "moderation: the guest was removed, told so and kept their history; an old link was refused and a new one let them back in; then they were banned, {removed} of their messages deleted, and a new link refused, in {:.1} s",
        started.elapsed().as_secs_f32()
    ))
}

const WAIT: Duration = Duration::from_secs(30);

type Seen = Arc<Mutex<Vec<UiEvent>>>;

fn recorder() -> (Sink, Seen) {
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let sink: Sink = Arc::new(move |e| {
        if let Ok(mut v) = s.lock() {
            v.push(e);
        }
    });
    (sink, seen)
}

async fn until<T>(what: &str, mut f: impl AsyncFnMut() -> Option<T>) -> Result<T, String> {
    let limit = Instant::now() + WAIT;
    loop {
        if let Some(t) = f().await {
            return Ok(t);
        }
        if Instant::now() >= limit {
            return Err(format!("gave up waiting for {what}"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn seen_any(seen: &Seen, f: impl Fn(&UiEvent) -> bool) -> bool {
    seen.lock().map(|v| v.iter().any(f)).unwrap_or(false)
}

/// Runs the self-test in `dir`; returns what it checked, line by line.
pub async fn run(dir: &Path) -> Result<Vec<String>, String> {
    let mut log = Vec::new();
    let err = |e: crate::error::UiError| format!("{} ({})", e.message, e.code);

    let (sink_a, seen_a) = recorder();
    let a = Backend::new(Some(&dir.join("host")), true, sink_a).map_err(err)?;
    let started = Instant::now();
    let created = a
        .create_community("Self test", true, Some("Ana"))
        .await
        .map_err(err)?;
    if created.community.me.profile_name.as_deref() != Some("Ana") {
        return Err(format!(
            "the owner's name wasn't set: {:?}",
            created.community.me
        ));
    }
    let reach = created
        .hosting
        .reach
        .as_ref()
        .map(|r| r.summary.clone())
        .ok_or_else(|| format!("hosting didn't start: {:?}", created.hosting.problem))?;
    let id = created.community.info.id.clone();
    log.push(format!(
        "started \"{}\" and it hosts itself ({reach}) in {:.1} s",
        created.community.info.name,
        started.elapsed().as_secs_f32()
    ));

    let general = until("#general to be ready", async || {
        a.channels(&id)
            .await
            .ok()?
            .into_iter()
            .find(|c| c.label == "#general" && c.keys_ready)
    })
    .await?;
    let sent = a
        .post(
            &id,
            &general.id,
            NewMessage {
                text: "hello from the self-test".into(),
                ..NewMessage::default()
            },
        )
        .await
        .map_err(err)?;
    until("the post to be confirmed", async || {
        seen_any(&seen_a, |e| matches!(e, UiEvent::Community { event, .. } if matches!(&**event, Event::Outbox { item } if item.item == sent.item && matches!(item.status, OutboxStatus::Delivered { .. }))))
            .then_some(())
    })
    .await?;
    let page = a.messages(&id, &general.id, None, 50).await.map_err(err)?;
    if !page
        .messages
        .iter()
        .any(|m| m.text == "hello from the self-test" && m.mine)
    {
        return Err("the post isn't in #general".into());
    }
    log.push("posted in #general; the community confirmed it".into());

    // Spike 17: nobody can be invited before the owner has saved the
    // recovery code; right after that, it works.
    match a.create_invite(&id, 1, Some(1)).await {
        Ok(_) => return Err("an invite link before the recovery code was saved".into()),
        Err(e) if e.code == "invite.save_code_first" && !e.action.is_empty() => {}
        Err(e) => return Err(err(e)),
    }
    save_code(&a, &id).await?;
    log.push("no invite link before the owner saved the recovery code; then saved it".into());

    let invite = a.create_invite(&id, 1, Some(1)).await.map_err(err)?;
    log.push(format!(
        "made a single-use invite link that works for {} day",
        invite.days
    ));

    let (sink_b, seen_b) = recorder();
    let b = Backend::new(Some(&dir.join("guest")), true, sink_b).map_err(err)?;
    let joining = Instant::now();
    let joined = b.join(&invite.link, Some("Bea")).await.map_err(err)?;
    let bea = joined.me.person.id.clone();
    log.push(format!(
        "a second app joined from the link in {:.1} s",
        joining.elapsed().as_secs_f32(),
    ));

    // Names: each sees the other by the name they chose, with a badge
    // from their key.
    let ana_seen = until("the guest to see the owner as Ana", async || {
        b.members(&id)
            .await
            .ok()?
            .into_iter()
            .find(|m| m.role == pooch_client::Role::Owner && m.person.name == "Ana")
    })
    .await?;
    let bea_seen = until("the owner to see the guest as Bea", async || {
        a.members(&id)
            .await
            .ok()?
            .into_iter()
            .find(|m| m.person.id == bea && m.person.name == "Bea")
    })
    .await?;
    log.push(format!(
        "names: the guest sees \"{}\" {} and the owner sees \"{}\" {} (with their badges)",
        ana_seen.person.name,
        ana_seen.person.badge.emoji,
        bea_seen.person.name,
        bea_seen.person.badge.emoji
    ));

    // Comparing numbers (spike 14): the same on both sides, remembered on
    // one of them, and taken back.
    let ana = ana_seen.person.id.clone();
    let mine = a.safety_number(&id, &bea).await.map_err(err)?;
    let theirs = b.safety_number(&id, &ana).await.map_err(err)?;
    if mine != theirs {
        return Err("the safety numbers differ".into());
    }
    let m = a.set_check(&id, &bea, Some(true)).await.map_err(err)?;
    if !m.check.is_some_and(|c| c.matched) {
        return Err("the comparison wasn't remembered".into());
    }
    let others = b.members(&id).await.map_err(err)?;
    if others.iter().any(|m| m.check.is_some()) {
        return Err("the guest was told about the owner's comparison".into());
    }
    let m = a.set_check(&id, &bea, None).await.map_err(err)?;
    if m.check.is_some() {
        return Err("the comparison wasn't forgotten".into());
    }
    log.push("numbers compared: the same on both sides; the mark is the owner's alone, and gone when taken back".into());

    // Presence: both are online, seen through the server; then the guest
    // appears offline, and the owner sees that.
    until("the owner to see the guest online", async || {
        a.presence(&id)
            .await
            .ok()?
            .iter()
            .any(|p| p.id == bea && p.presence == pooch_client::Presence::Online)
            .then_some(())
    })
    .await?;
    until("the guest to see the owner online", async || {
        b.members(&id)
            .await
            .ok()?
            .iter()
            .any(|m| {
                m.role == pooch_client::Role::Owner && m.presence == pooch_client::Presence::Online
            })
            .then_some(())
    })
    .await?;
    b.set_appear_offline(&id, true).await.map_err(err)?;
    until("the owner to see the guest go offline", async || {
        (!a.presence(&id).await.ok()?.iter().any(|p| p.id == bea)).then_some(())
    })
    .await?;
    b.set_appear_offline(&id, false).await.map_err(err)?;
    until("the owner to see the guest back", async || {
        a.presence(&id)
            .await
            .ok()?
            .iter()
            .any(|p| p.id == bea)
            .then_some(())
    })
    .await?;
    log.push(
        "presence: each sees the other online; \"appear offline\" hides the guest from the owner, and switching it off shows them again"
            .into(),
    );
    let g2 = until("#general to be ready for the guest", async || {
        b.channels(&id)
            .await
            .ok()?
            .into_iter()
            .find(|c| c.label == "#general" && c.keys_ready)
    })
    .await?;
    b.post(
        &id,
        &g2.id,
        NewMessage {
            text: "hi back from the guest".into(),
            ..NewMessage::default()
        },
    )
    .await
    .map_err(err)?;
    until("the guest's message to arrive", async || {
        seen_any(&seen_a, |e| matches!(e, UiEvent::Community { event, .. } if matches!(&**event, Event::Message { message, .. } if message.text == "hi back from the guest")))
            .then_some(())
    })
    .await?;
    log.push("the first app got the guest's message on its event stream".into());

    log.push(picture_step(&a, &b, &id, dir).await?);
    log.push(search_step(&b, &id, dir, &seen_b).await?);
    log.push(thread_step(&a, &b, &id, &bea, &seen_a).await?);
    log.push(notice_step(&a, &b, &id, &bea, &seen_b).await?);
    // From here on the guest is on another computer.
    let (b, words) = recovery_step(&a, b, &id, &bea, dir).await?;
    log.push(words);
    log.push(moderation_step(&a, &b, &id, &bea, &seen_a).await?);

    let closing = Instant::now();
    b.shutdown().await;
    a.shutdown().await;
    log.push(format!(
        "both closed cleanly in {:.1} s",
        closing.elapsed().as_secs_f32()
    ));
    Ok(log)
}

/// The stack the self-test gets. The main thread's depends on the system:
/// 1 MB on Windows, too little for all of it in a debug build. (The window's
/// commands run on other threads, with 2 MB everywhere.)
const STACK: usize = 8 * 1024 * 1024;

/// The `--self-test` entry point: runs [`run`], prints the result, and
/// returns the process exit code.
pub fn main(dir: Option<&str>) -> i32 {
    let dir = dir.map(str::to_string);
    let run = std::thread::Builder::new()
        .name("self-test".into())
        .stack_size(STACK)
        .spawn(move || run_and_print(dir.as_deref()));
    match run {
        // A panic has already printed its message.
        Ok(t) => t.join().unwrap_or(101),
        Err(e) => {
            eprintln!("self-test: couldn't start: {e}");
            1
        }
    }
}

fn run_and_print(dir: Option<&str>) -> i32 {
    let (dir, temporary) = match dir {
        Some(d) => (std::path::PathBuf::from(d), false),
        None => (
            std::env::temp_dir().join(format!(
                "pooch-desktop-self-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            )),
            true,
        ),
    };
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("self-test: couldn't start: {e}");
            return 1;
        }
    };
    let result = rt.block_on(run(&dir));
    if temporary {
        let _ = std::fs::remove_dir_all(&dir);
    }
    match result {
        Ok(lines) => {
            for l in lines {
                println!("ok: {l}");
            }
            println!("self-test passed");
            0
        }
        Err(e) => {
            eprintln!("self-test FAILED: {e}");
            1
        }
    }
}
