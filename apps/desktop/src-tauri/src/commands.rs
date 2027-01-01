//! The Tauri commands: one per thing the window can ask for, each a
//! one-line call into [`Backend`].
//!
//! The list here, [`COMMANDS`], the app manifest in `build.rs` and the
//! window's capability (`capabilities/main.json`) must agree; a test
//! checks that. Arguments arrive in camelCase from the window and are
//! named here in snake_case (Tauri's default mapping).

use pooch_client::{
    BannedPerson, ChannelInfo, CleanUp, CodeInfo, CommunityInfo, ConnectionStatus, DeleteHere,
    DeleteWindow, DeviceInfo, DeviceNews, DoctorFinding, FileCheck, FileLimits, ForYou, KeptFiles,
    LinksOff, MemberInfo, MemberPresence, MessagePage, MessageRef, ModLogEntry, MyChange,
    NewMessage, OutboxEntry, PeopleLine, PrivateDo, PrivateNotes, Review, Role, SearchPage,
    SearchQuery, StartedThread, TaskUpdate, ThreadInfo, Typed,
};
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{Manager, Runtime, State};

use crate::backend::{
    AttachedFile, Backend, Created, Hosting, HostingStatus, Invite, Saved, Snapshot,
};
use crate::error::UiError;
use crate::notices::{MAX_BODY, MAX_TITLE, Place, line};
use crate::recovering::{Begun, ShownSheet};

/// Every command the window may call (also listed in `build.rs`).
pub const COMMANDS: &[&str] = &[
    "app_info",
    "list_communities",
    "open_community",
    "create_community",
    "join_community",
    "start_hosting",
    "stop_hosting",
    "hosting_status",
    "members",
    "channels",
    "connection",
    "messages",
    "post",
    "edit",
    "delete_message",
    "react",
    "outbox",
    "retry",
    "discard",
    "create_channel",
    "rename_channel",
    "set_channel_members",
    "open_dm",
    "create_invite",
    "set_offline",
    "doctor",
    "get_prefs",
    "set_prefs",
    "notify",
    "set_title",
    "set_profile",
    "set_nickname",
    "safety_number",
    "set_check",
    "presence",
    "set_appear_offline",
    "appears_offline",
    "set_idle",
    "set_topic",
    "set_restricted",
    "pause_agent",
    "mute_agent",
    "answer_approval",
    "attach_start",
    "attach_data",
    "attach_check",
    "attach_preview",
    "attach_remove",
    "post_files",
    "save_file",
    "stop_file",
    "set_agent_files",
    "set_file_limits",
    "remove_member",
    "ban_member",
    "unban_member",
    "set_role",
    "banned",
    "reviews",
    "decide_review",
    "moderation_log",
    "turn_off_links",
    "links_off",
    "clean_ups",
    "stop_clean_up",
    "check_again",
    "rejoin",
    "messages_near",
    "search",
    "kept_files",
    "set_kept_limit",
    "clear_files",
    "set_unsent",
    "close_window",
    "hide_window",
    "people_lines",
    "threads",
    "start_thread",
    "update_task",
    "readers",
    "for_you",
    "my_devices",
    "device_news",
    "answer_device_news",
    "code_info",
    "code_sheet",
    "save_code_sheet",
    "confirm_code",
    "skip_code",
    "check_code",
    "replace_code",
    "community_address",
    "recover_begin",
    "recover_finish",
    "recover_cancel",
    "my_changes",
    "undo_change",
    "private_notes",
    "private_ask",
    "private_do",
];

/// What the window learns at start.
#[derive(Clone, Debug, serde::Serialize)]
pub struct AppInfo {
    /// Pooch has an icon in the tray, so its window can be hidden.
    pub tray: bool,
    /// The app's version.
    pub version: String,
    /// The data folder (shown in the Connection panel).
    pub data_dir: String,
    /// The app's settings.
    pub prefs: serde_json::Value,
    /// People's direct messages are private conversations (off for now).
    pub private_messages: bool,
}

/// The app's version, data folder and settings.
#[tauri::command]
pub fn app_info<R: Runtime>(app: tauri::AppHandle<R>, state: State<'_, Backend>) -> AppInfo {
    AppInfo {
        tray: crate::tray::exists(&app),
        version: pooch_client::VERSION.into(),
        data_dir: state.data_dir().display().to_string(),
        prefs: state.prefs(),
        private_messages: pooch_client::private_messages(),
    }
}

/// Communities you're in on this computer.
#[tauri::command]
pub fn list_communities(state: State<'_, Backend>) -> Result<Vec<CommunityInfo>, UiError> {
    state.communities()
}

/// Opens a community and returns what the window shows.
#[tauri::command]
pub async fn open_community(
    state: State<'_, Backend>,
    community: String,
) -> Result<Snapshot, UiError> {
    state.open_community(&community).await
}

/// Starts a community hosted here, with your display name in it.
#[tauri::command]
pub async fn create_community(
    state: State<'_, Backend>,
    name: String,
    history: bool,
    your_name: Option<String>,
) -> Result<Created, UiError> {
    state
        .create_community(&name, history, your_name.as_deref())
        .await
}

/// Joins from an invite link, with your display name.
#[tauri::command]
pub async fn join_community(
    state: State<'_, Backend>,
    link: String,
    your_name: Option<String>,
) -> Result<Snapshot, UiError> {
    state.join(&link, your_name.as_deref()).await
}

/// Sets your display name and avatar.
#[tauri::command]
pub async fn set_profile(
    state: State<'_, Backend>,
    community: String,
    name: String,
    avatar: Option<String>,
) -> Result<MemberInfo, UiError> {
    state
        .set_profile(&community, &name, avatar.as_deref())
        .await
}

/// Sets or clears a private nickname.
#[tauri::command]
pub async fn set_nickname(
    state: State<'_, Backend>,
    community: String,
    member: String,
    nickname: Option<String>,
) -> Result<MemberInfo, UiError> {
    state
        .set_nickname(&community, &member, nickname.as_deref())
        .await
}

/// The safety number to compare with someone.
#[tauri::command]
pub async fn safety_number(
    state: State<'_, Backend>,
    community: String,
    member: String,
) -> Result<String, UiError> {
    state.safety_number(&community, &member).await
}

/// Remembers whether the numbers matched (`null`: forgets it). On this
/// device only.
#[tauri::command]
pub async fn set_check(
    state: State<'_, Backend>,
    community: String,
    member: String,
    matched: Option<bool>,
) -> Result<MemberInfo, UiError> {
    state.set_check(&community, &member, matched).await
}

/// Who's around.
#[tauri::command]
pub async fn presence(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<MemberPresence>, UiError> {
    state.presence(&community).await
}

/// "Appear offline".
#[tauri::command]
pub async fn set_appear_offline(
    state: State<'_, Backend>,
    community: String,
    hidden: bool,
) -> Result<(), UiError> {
    state.set_appear_offline(&community, hidden).await
}

/// True if you appear offline.
#[tauri::command]
pub async fn appears_offline(
    state: State<'_, Backend>,
    community: String,
) -> Result<bool, UiError> {
    state.appears_offline(&community).await
}

/// Idle or back (the window's inactivity timer).
#[tauri::command]
pub async fn set_idle(state: State<'_, Backend>, idle: bool) -> Result<(), UiError> {
    state.set_idle(idle).await
}

/// Sets or clears a channel's topic.
#[tauri::command]
pub async fn set_topic(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    topic: String,
) -> Result<ChannelInfo, UiError> {
    state.set_topic(&community, &channel, &topic).await
}

/// Restricts a channel to these people (`people` given) or opens it.
#[tauri::command]
pub async fn set_restricted(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    people: Option<Vec<String>>,
) -> Result<ChannelInfo, UiError> {
    state
        .set_restricted(&community, &channel, people.as_deref())
        .await
}

/// Pauses or resumes one of your agents.
#[tauri::command]
pub async fn pause_agent(
    state: State<'_, Backend>,
    community: String,
    member: String,
    paused: bool,
) -> Result<MemberInfo, UiError> {
    state.pause_agent(&community, &member, paused).await
}

/// Mutes or unmutes an agent.
#[tauri::command]
pub async fn mute_agent(
    state: State<'_, Backend>,
    community: String,
    member: String,
    muted: bool,
) -> Result<MemberInfo, UiError> {
    state.mute_agent(&community, &member, muted).await
}

/// Approves or denies an agent's request.
#[tauri::command]
pub async fn answer_approval(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    request: String,
    approve: bool,
) -> Result<OutboxEntry, UiError> {
    state
        .answer_approval(&community, &channel, &request, approve)
        .await
}

/// Switches hosting on.
#[tauri::command]
pub async fn start_hosting(
    state: State<'_, Backend>,
    community: String,
) -> Result<Hosting, UiError> {
    state.start_hosting(&community).await
}

/// Switches hosting off.
#[tauri::command]
pub async fn stop_hosting(
    state: State<'_, Backend>,
    community: String,
) -> Result<Hosting, UiError> {
    state.stop_hosting(&community).await
}

/// Hosting and who is connected.
#[tauri::command]
pub async fn hosting_status(
    state: State<'_, Backend>,
    community: String,
) -> Result<HostingStatus, UiError> {
    state.hosting_status(&community).await
}

/// Members.
#[tauri::command]
pub async fn members(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<MemberInfo>, UiError> {
    state.members(&community).await
}

/// Channels and DMs.
#[tauri::command]
pub async fn channels(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<ChannelInfo>, UiError> {
    state.channels(&community).await
}

/// The connection.
#[tauri::command]
pub async fn connection(
    state: State<'_, Backend>,
    community: String,
) -> Result<ConnectionStatus, UiError> {
    state.connection(&community).await
}

/// A page of messages.
#[tauri::command]
pub async fn messages(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    before: Option<String>,
    limit: usize,
) -> Result<MessagePage, UiError> {
    state
        .messages(&community, &channel, before.as_deref(), limit)
        .await
}

/// Messages around one of them, or those after it (spike 11).
#[tauri::command]
pub async fn messages_near(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    message: String,
    after: bool,
    limit: usize,
) -> Result<MessagePage, UiError> {
    state
        .messages_near(&community, &channel, &message, after, limit)
        .await
}

/// Searches the messages on this device (spike 11). Nothing leaves it,
/// and nothing about the search is kept.
#[tauri::command]
pub async fn search(
    state: State<'_, Backend>,
    community: String,
    query: SearchQuery,
) -> Result<SearchPage, UiError> {
    state.search(&community, &query).await
}

/// What is for you in a community, newest first (spike 13). From this
/// device only.
#[tauri::command]
pub async fn for_you(
    state: State<'_, Backend>,
    community: String,
    limit: usize,
) -> Result<Vec<ForYou>, UiError> {
    state.for_you(&community, limit).await
}

/// Your devices in a community (spike 16). Only to look at: adding and
/// removing one is for the command line.
#[tauri::command]
pub async fn my_devices(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<DeviceInfo>, UiError> {
    state.my_devices(&community).await
}

/// Devices added to your account or removed from it that you haven't
/// answered (spike 16).
#[tauri::command]
pub async fn device_news(
    state: State<'_, Backend>,
    community: String,
) -> Result<DeviceNews, UiError> {
    state.device_news(&community).await
}

/// You know about them; answers with what is still open. Nothing is sent.
#[tauri::command]
pub async fn answer_device_news(
    state: State<'_, Backend>,
    community: String,
    until: u64,
) -> Result<DeviceNews, UiError> {
    state.answer_device_news(&community, until).await
}

/// The threads in a channel or DM (spike 12).
#[tauri::command]
pub async fn threads(
    state: State<'_, Backend>,
    community: String,
    channel: String,
) -> Result<Vec<ThreadInfo>, UiError> {
    state.threads(&community, &channel).await
}

/// Starts a thread on a message (spike 12).
#[tauri::command]
pub async fn start_thread(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    root: MessageRef,
    title: String,
) -> Result<StartedThread, UiError> {
    state.start_thread(&community, &channel, root, &title).await
}

/// Makes a thread a task, or changes its task (spike 12).
#[tauri::command]
pub async fn update_task(
    state: State<'_, Backend>,
    community: String,
    thread: String,
    change: TaskUpdate,
) -> Result<OutboxEntry, UiError> {
    state.update_task(&community, &thread, change).await
}

/// Who can read a channel, DM or thread: who a task there can be given to
/// (spike 12).
#[tauri::command]
pub async fn readers(
    state: State<'_, Backend>,
    community: String,
    channel: String,
) -> Result<Vec<MemberInfo>, UiError> {
    state.readers(&community, &channel).await
}

/// What downloaded files take on this device, and may take (spike 11).
#[tauri::command]
pub async fn kept_files(
    state: State<'_, Backend>,
    community: String,
) -> Result<KeptFiles, UiError> {
    state.kept_files(&community).await
}

/// Changes how much they may take.
#[tauri::command]
pub async fn set_kept_limit(
    state: State<'_, Backend>,
    community: String,
    limit: u64,
) -> Result<KeptFiles, UiError> {
    state.set_kept_limit(&community, limit).await
}

/// Removes the downloaded files kept on this device.
#[tauri::command]
pub async fn clear_files(
    state: State<'_, Backend>,
    community: String,
) -> Result<KeptFiles, UiError> {
    state.clear_files(&community).await
}

/// Whether a message box holds files that weren't sent: then closing the
/// window asks first (spike 11).
#[tauri::command]
pub fn set_unsent(state: State<'_, Backend>, unsent: bool) {
    state.set_unsent(unsent);
}

/// Closes the window, after the person was asked.
#[tauri::command]
pub fn close_window<R: Runtime>(app: tauri::AppHandle<R>, state: State<'_, Backend>) {
    state.set_unsent(false);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.destroy();
    }
}

/// Hides the window, if there is an icon in the tray to bring it
/// back. Says whether it did.
#[tauri::command]
pub fn hide_window<R: Runtime>(app: tauri::AppHandle<R>) -> bool {
    crate::tray::hide(&app)
}

/// Posts a message.
#[tauri::command]
pub async fn post(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    message: NewMessage,
) -> Result<OutboxEntry, UiError> {
    state.post(&community, &channel, message).await
}

/// Edits one of your messages.
#[tauri::command]
pub async fn edit(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    target: MessageRef,
    text: String,
) -> Result<OutboxEntry, UiError> {
    state.edit(&community, &channel, target, &text).await
}

/// Deletes a message: yours, or as a moderator someone else's.
#[tauri::command]
pub async fn delete_message(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    target: MessageRef,
) -> Result<OutboxEntry, UiError> {
    state.delete(&community, &channel, target).await
}

/// Adds or takes away a reaction.
#[tauri::command]
pub async fn react(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    target: MessageRef,
    emoji: String,
    on: bool,
) -> Result<OutboxEntry, UiError> {
    state.react(&community, &channel, target, &emoji, on).await
}

/// The outbox.
#[tauri::command]
pub async fn outbox(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<OutboxEntry>, UiError> {
    state.outbox(&community).await
}

/// Retries a "not sent" item.
#[tauri::command]
pub async fn retry(state: State<'_, Backend>, community: String, item: u64) -> Result<(), UiError> {
    state.retry(&community, item).await
}

/// Discards an unsent item.
#[tauri::command]
pub async fn discard(
    state: State<'_, Backend>,
    community: String,
    item: u64,
) -> Result<(), UiError> {
    state.discard(&community, item).await
}

/// Creates a channel.
#[tauri::command]
pub async fn create_channel(
    state: State<'_, Backend>,
    community: String,
    name: String,
    restricted: bool,
) -> Result<ChannelInfo, UiError> {
    state.create_channel(&community, &name, restricted).await
}

/// Renames a channel.
#[tauri::command]
pub async fn rename_channel(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    name: String,
) -> Result<ChannelInfo, UiError> {
    state.rename_channel(&community, &channel, &name).await
}

/// Changes who is in a restricted channel.
#[tauri::command]
pub async fn set_channel_members(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    add: Vec<String>,
    remove: Vec<String>,
) -> Result<ChannelInfo, UiError> {
    state
        .set_channel_members(&community, &channel, &add, &remove)
        .await
}

/// Opens (or finds) a DM.
#[tauri::command]
pub async fn open_dm(
    state: State<'_, Backend>,
    community: String,
    people: Vec<String>,
) -> Result<ChannelInfo, UiError> {
    state.open_dm(&community, &people).await
}

/// Makes an invite link.
#[tauri::command]
pub async fn create_invite(
    state: State<'_, Backend>,
    community: String,
    days: u64,
    uses: Option<u32>,
) -> Result<Invite, UiError> {
    state.create_invite(&community, days, uses).await
}

/// Works offline, or back online.
#[tauri::command]
pub async fn set_offline(
    state: State<'_, Backend>,
    community: String,
    offline: bool,
) -> Result<(), UiError> {
    state.set_offline(&community, offline).await
}

/// The doctor's checks (and, with `fix`, its safe repair).
#[tauri::command]
pub async fn doctor(state: State<'_, Backend>, fix: bool) -> Result<Vec<DoctorFinding>, UiError> {
    state.doctor(fix).await
}

/// The app's settings.
#[tauri::command]
pub fn get_prefs(state: State<'_, Backend>) -> serde_json::Value {
    state.prefs()
}

/// Saves the app's settings.
#[tauri::command]
pub fn set_prefs(state: State<'_, Backend>, value: serde_json::Value) -> Result<(), UiError> {
    state.save_prefs(&value)
}

/// Shows a desktop notification, and remembers what a click on it opens
/// (`to`). Done from this side so the window needs no notification
/// permission of its own. The words are made plain here whatever the
/// window sends ([`crate::notices`]).
#[tauri::command]
pub fn notify<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Backend>,
    title: String,
    body: String,
    to: Option<Place>,
) {
    use tauri_plugin_notification::NotificationExt;
    let id = state.add_notice(to.unwrap_or_default());
    // Best effort: a desktop without a notification service just
    // doesn't show it.
    let _ = app
        .notification()
        .builder()
        .id(id)
        .title(line(&title, MAX_TITLE))
        .body(line(&body, MAX_BODY))
        .show();
}

/// Sets the window's title (it carries the unread count).
#[tauri::command]
pub fn set_title<R: Runtime>(app: tauri::AppHandle<R>, title: String) {
    if let Some(w) = app.get_webview_window("main") {
        let title: String = title.chars().take(120).collect();
        let _ = w.set_title(&title);
    }
}

/// Starts attaching a file (spike 9); returns its handle.
#[tauri::command]
pub async fn attach_start(
    state: State<'_, Backend>,
    community: String,
    name: String,
    size: u64,
) -> Result<String, UiError> {
    state.attach_start(&community, &name, size).await
}

/// The next slice of a file being attached. The bytes are the request's
/// body; the headers `attach` and `offset` say which file and where.
#[tauri::command]
pub async fn attach_data(state: State<'_, Backend>, request: Request<'_>) -> Result<(), UiError> {
    let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
    let attach = header("attach").ok_or_else(UiError::not_attached)?;
    let offset = header("offset")
        .and_then(|v| v.parse().ok())
        .ok_or_else(UiError::file_changed)?;
    let bytes = match request.body() {
        InvokeBody::Raw(b) => b.clone(),
        // Webviews that can't send bytes send a list of numbers.
        InvokeBody::Json(v) => {
            serde_json::from_value(v.clone()).map_err(|_| UiError::file_changed())?
        }
    };
    state.attach_data(attach, offset, bytes).await
}

/// What an attached file is, and what to say before it is sent.
#[tauri::command]
pub async fn attach_check(
    state: State<'_, Backend>,
    community: String,
    attach: String,
) -> Result<FileCheck, UiError> {
    state.attach_check(&community, &attach).await
}

/// An attached picture's preview, as bytes.
#[tauri::command]
pub fn attach_preview(state: State<'_, Backend>, attach: String) -> Result<Response, UiError> {
    state.attach_preview(&attach).map(Response::new)
}

/// Takes an attached file out again.
#[tauri::command]
pub fn attach_remove(state: State<'_, Backend>, attach: String) {
    state.attach_remove(&attach);
}

/// Posts a message with attached files.
#[tauri::command]
pub async fn post_files(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    message: NewMessage,
    files: Vec<AttachedFile>,
) -> Result<OutboxEntry, UiError> {
    state.post_files(&community, &channel, message, files).await
}

/// Saves a file from a message into the Downloads folder. The window
/// can't choose where: it is told.
#[tauri::command]
pub async fn save_file<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Backend>,
    community: String,
    message: MessageRef,
    index: usize,
) -> Result<Saved, UiError> {
    let folder = downloads(&app)?;
    state.save_file(&community, &message, index, &folder).await
}

fn downloads<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<std::path::PathBuf, UiError> {
    app.path()
        .download_dir()
        .or_else(|_| app.path().home_dir().map(|h| h.join("Downloads")))
        .ok()
        .filter(|d| d.is_dir())
        .ok_or_else(UiError::no_downloads)
}

/// Stops a download.
#[tauri::command]
pub async fn stop_file(
    state: State<'_, Backend>,
    community: String,
    message: MessageRef,
    index: usize,
) -> Result<(), UiError> {
    state.stop_file(&community, &message, index).await
}

/// Lets an agent open files, or stops it.
#[tauri::command]
pub async fn set_agent_files(
    state: State<'_, Backend>,
    community: String,
    member: String,
    allowed: bool,
) -> Result<MemberInfo, UiError> {
    state.set_agent_files(&community, &member, allowed).await
}

/// Changes the limits on files of a community hosted here.
#[tauri::command]
pub async fn set_file_limits(
    state: State<'_, Backend>,
    community: String,
    max_file: u64,
    max_total: u64,
) -> Result<(), UiError> {
    let limits = FileLimits {
        max_file,
        max_total,
    };
    state.set_file_limits(&community, limits).await
}

/// Removes someone, and maybe turns off the open invite links (spike 10).
#[tauri::command]
pub async fn remove_member(
    state: State<'_, Backend>,
    community: String,
    member: String,
    links_off: bool,
) -> Result<MemberInfo, UiError> {
    state.remove_member(&community, &member, links_off).await
}

/// Bans someone, and maybe deletes their messages that far back.
#[tauri::command]
pub async fn ban_member(
    state: State<'_, Backend>,
    community: String,
    member: String,
    delete: Option<DeleteWindow>,
    links_off: bool,
) -> Result<MemberInfo, UiError> {
    state
        .ban_member(&community, &member, delete, links_off)
        .await
}

/// Lifts a ban.
#[tauri::command]
pub async fn unban_member(
    state: State<'_, Backend>,
    community: String,
    member: String,
) -> Result<MemberInfo, UiError> {
    state.unban_member(&community, &member).await
}

/// Makes someone a member, a moderator or an admin.
#[tauri::command]
pub async fn set_role(
    state: State<'_, Backend>,
    community: String,
    member: String,
    role: Role,
) -> Result<MemberInfo, UiError> {
    state.set_role(&community, &member, role).await
}

/// Who is banned.
#[tauri::command]
pub async fn banned(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<BannedPerson>, UiError> {
    state.banned(&community).await
}

/// What waits for the owner's decision.
#[tauri::command]
pub async fn reviews(state: State<'_, Backend>, community: String) -> Result<Vec<Review>, UiError> {
    state.reviews(&community).await
}

/// The owner upholds or dismisses a removal or ban.
#[tauri::command]
pub async fn decide_review(
    state: State<'_, Backend>,
    community: String,
    member: String,
    uphold: bool,
) -> Result<MemberInfo, UiError> {
    state.decide_review(&community, &member, uphold).await
}

/// What happened to people in a channel, for the quiet lines.
#[tauri::command]
pub async fn people_lines(
    state: State<'_, Backend>,
    community: String,
    channel: String,
) -> Result<Vec<PeopleLine>, UiError> {
    state.people_lines(&community, &channel).await
}

/// The moderation log.
#[tauri::command]
pub async fn moderation_log(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<ModLogEntry>, UiError> {
    state.moderation_log(&community).await
}

/// Turns off every open invite link.
#[tauri::command]
pub async fn turn_off_links(state: State<'_, Backend>, community: String) -> Result<(), UiError> {
    state.turn_off_links(&community).await
}

/// Where turning off the links stands.
#[tauri::command]
pub async fn links_off(state: State<'_, Backend>, community: String) -> Result<LinksOff, UiError> {
    state.links_off(&community).await
}

/// Banned people whose messages are being deleted.
#[tauri::command]
pub async fn clean_ups(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<CleanUp>, UiError> {
    state.clean_ups(&community).await
}

/// Stops deleting someone's messages.
#[tauri::command]
pub async fn stop_clean_up(
    state: State<'_, Backend>,
    community: String,
    member: String,
) -> Result<(), UiError> {
    state.stop_clean_up(&community, &member).await
}

/// Removed or banned: asks once whether that still stands.
#[tauri::command]
pub async fn check_again(state: State<'_, Backend>, community: String) -> Result<(), UiError> {
    state.check_again(&community).await
}

/// Comes back with a new invite link after a removal.
#[tauri::command]
pub async fn rejoin(
    state: State<'_, Backend>,
    community: String,
    link: String,
) -> Result<Snapshot, UiError> {
    state.rejoin(&community, &link).await
}

// ---- Recovery codes (spike 17). `code`, `old` and `answers` are `Typed`,
// which never prints itself. ----

/// Where you stand with your recovery code.
#[tauri::command]
pub async fn code_info(state: State<'_, Backend>, community: String) -> Result<CodeInfo, UiError> {
    state.code_info(&community).await
}

/// The code that waits to be saved, for the screen that shows it.
#[tauri::command]
pub async fn code_sheet(
    state: State<'_, Backend>,
    community: String,
) -> Result<ShownSheet, UiError> {
    state.code_sheet(&community).await
}

/// Writes it into a file in the Downloads folder that only you can read.
#[tauri::command]
pub async fn save_code_sheet<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Backend>,
    community: String,
) -> Result<Saved, UiError> {
    let folder = downloads(&app)?;
    state.save_code_sheet(&community, &folder).await
}

/// You saved it: two of its parts, by number (from 0).
#[tauri::command]
pub async fn confirm_code(
    state: State<'_, Backend>,
    community: String,
    answers: Vec<(usize, Typed)>,
) -> Result<CodeInfo, UiError> {
    state.confirm_code(&community, answers).await
}

/// You don't want one. Final.
#[tauri::command]
pub async fn skip_code(state: State<'_, Backend>, community: String) -> Result<CodeInfo, UiError> {
    state.skip_code(&community).await
}

/// Looks for typing mistakes. Asks nobody.
#[tauri::command]
pub fn check_code(code: Typed) -> Result<(), UiError> {
    code.code()?;
    Ok(())
}

/// Asks the community for a new code in place of the old one.
#[tauri::command]
pub async fn replace_code(
    state: State<'_, Backend>,
    community: String,
    old: Typed,
) -> Result<CodeInfo, UiError> {
    state.replace_code(&community, &old).await
}

/// The address of a community this computer knows.
#[tauri::command]
pub fn community_address(state: State<'_, Backend>, community: String) -> Result<String, UiError> {
    state.community_address(&community)
}

/// Proves a code, and tells what using it would do.
#[tauri::command]
pub async fn recover_begin(
    state: State<'_, Backend>,
    address: String,
    code: Typed,
) -> Result<Begun, UiError> {
    state.recover_begin(&address, &code).await
}

/// Uses it.
#[tauri::command]
pub async fn recover_finish(state: State<'_, Backend>) -> Result<Snapshot, UiError> {
    state.recover_finish().await
}

/// Doesn't.
#[tauri::command]
pub async fn recover_cancel(state: State<'_, Backend>) -> Result<(), UiError> {
    state.recover_cancel().await;
    Ok(())
}

/// What your devices changed in a community, latest first.
#[tauri::command]
pub async fn my_changes(
    state: State<'_, Backend>,
    community: String,
) -> Result<Vec<MyChange>, UiError> {
    state.my_changes(&community).await
}

/// Undoes one of them.
#[tauri::command]
pub async fn undo_change(
    state: State<'_, Backend>,
    community: String,
    change: String,
) -> Result<(), UiError> {
    state.undo_change(&community, &change).await
}

/// What happened to private messages that isn't in any conversation.
#[tauri::command]
pub async fn private_notes(
    state: State<'_, Backend>,
    community: String,
) -> Result<PrivateNotes, UiError> {
    state.private_notes(&community).await
}

/// What deleting a private message on this device only would mean.
#[tauri::command]
pub async fn private_ask(
    state: State<'_, Backend>,
    community: String,
    channel: String,
    message: String,
) -> Result<DeleteHere, UiError> {
    state.private_ask(&community, &channel, &message).await
}

/// Does what only private conversations have.
#[tauri::command]
pub async fn private_do(
    state: State<'_, Backend>,
    community: String,
    what: PrivateDo,
) -> Result<(), UiError> {
    state.private_do(&community, what).await
}

/// The invoke handler with every command in [`COMMANDS`].
#[macro_export]
#[doc(hidden)]
macro_rules! pooch_handler {
    () => {
        tauri::generate_handler![
            $crate::commands::app_info,
            $crate::commands::list_communities,
            $crate::commands::open_community,
            $crate::commands::create_community,
            $crate::commands::join_community,
            $crate::commands::start_hosting,
            $crate::commands::stop_hosting,
            $crate::commands::hosting_status,
            $crate::commands::members,
            $crate::commands::channels,
            $crate::commands::connection,
            $crate::commands::messages,
            $crate::commands::post,
            $crate::commands::edit,
            $crate::commands::delete_message,
            $crate::commands::react,
            $crate::commands::outbox,
            $crate::commands::retry,
            $crate::commands::discard,
            $crate::commands::create_channel,
            $crate::commands::rename_channel,
            $crate::commands::set_channel_members,
            $crate::commands::open_dm,
            $crate::commands::create_invite,
            $crate::commands::set_offline,
            $crate::commands::doctor,
            $crate::commands::get_prefs,
            $crate::commands::set_prefs,
            $crate::commands::notify,
            $crate::commands::set_title,
            $crate::commands::set_profile,
            $crate::commands::set_nickname,
            $crate::commands::safety_number,
            $crate::commands::set_check,
            $crate::commands::presence,
            $crate::commands::set_appear_offline,
            $crate::commands::appears_offline,
            $crate::commands::set_idle,
            $crate::commands::set_topic,
            $crate::commands::set_restricted,
            $crate::commands::pause_agent,
            $crate::commands::mute_agent,
            $crate::commands::answer_approval,
            $crate::commands::attach_start,
            $crate::commands::attach_data,
            $crate::commands::attach_check,
            $crate::commands::attach_preview,
            $crate::commands::attach_remove,
            $crate::commands::post_files,
            $crate::commands::save_file,
            $crate::commands::stop_file,
            $crate::commands::set_agent_files,
            $crate::commands::set_file_limits,
            $crate::commands::remove_member,
            $crate::commands::ban_member,
            $crate::commands::unban_member,
            $crate::commands::set_role,
            $crate::commands::banned,
            $crate::commands::reviews,
            $crate::commands::decide_review,
            $crate::commands::moderation_log,
            $crate::commands::turn_off_links,
            $crate::commands::links_off,
            $crate::commands::clean_ups,
            $crate::commands::stop_clean_up,
            $crate::commands::check_again,
            $crate::commands::rejoin,
            $crate::commands::messages_near,
            $crate::commands::search,
            $crate::commands::kept_files,
            $crate::commands::set_kept_limit,
            $crate::commands::clear_files,
            $crate::commands::set_unsent,
            $crate::commands::close_window,
            $crate::commands::hide_window,
            $crate::commands::people_lines,
            $crate::commands::for_you,
            $crate::commands::threads,
            $crate::commands::start_thread,
            $crate::commands::update_task,
            $crate::commands::readers,
            $crate::commands::my_devices,
            $crate::commands::device_news,
            $crate::commands::answer_device_news,
            $crate::commands::code_info,
            $crate::commands::code_sheet,
            $crate::commands::save_code_sheet,
            $crate::commands::confirm_code,
            $crate::commands::skip_code,
            $crate::commands::check_code,
            $crate::commands::replace_code,
            $crate::commands::community_address,
            $crate::commands::recover_begin,
            $crate::commands::recover_finish,
            $crate::commands::recover_cancel,
            $crate::commands::my_changes,
            $crate::commands::undo_change,
            $crate::commands::private_notes,
            $crate::commands::private_ask,
            $crate::commands::private_do,
        ]
    };
}
