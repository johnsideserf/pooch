//! The command layer, driven over Tauri's IPC exactly as the window calls
//! it (camelCase arguments, JSON results), with the app's real config and
//! capability, so the access rules are checked too:
//!
//! - every command in `COMMANDS` is in `build.rs` and allowed by
//!   `capabilities/main.json`, and nothing else is;
//! - each command reaches the right `pooch-client` call and returns its
//!   result, end to end with real communities on this computer;
//! - errors arrive as plain words (`code`, `message`, `action`).

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use pooch_desktop::backend::{Backend, Sink};
use pooch_desktop::commands::COMMANDS;
use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindow};

const WAIT: Duration = Duration::from_secs(30);

fn app(dir: &std::path::Path) -> (tauri::App<MockRuntime>, WebviewWindow<MockRuntime>) {
    let sink: Sink = Arc::new(|_| {});
    let backend = Backend::new(Some(dir), true, sink).unwrap();
    let app = mock_builder()
        .manage(backend)
        .invoke_handler(pooch_desktop::pooch_handler!())
        .build(tauri::generate_context!())
        .unwrap();
    let w = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    (app, w)
}

/// Calls a command as the window would.
fn call(w: &WebviewWindow<MockRuntime>, cmd: &str, args: Value) -> Result<Value, Value> {
    get_ipc_response(
        w,
        InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: pooch_desktop::DEV_URL.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|b| b.deserialize::<Value>().unwrap())
}

fn ok(w: &WebviewWindow<MockRuntime>, cmd: &str, args: Value) -> Value {
    call(w, cmd, args).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

/// An error in plain words, with the code given.
fn refused(w: &WebviewWindow<MockRuntime>, cmd: &str, args: Value, code: &str) -> Value {
    let e = call(w, cmd, args).expect_err(cmd);
    assert_eq!(e["code"], code, "{cmd}: {e}");
    assert!(e["message"].as_str().is_some_and(|m| !m.is_empty()), "{e}");
    assert!(e["action"].is_string(), "{e}");
    e
}

/// Spike 17: an invite is refused until the owner has saved the recovery
/// code, with what to do about it, and works right after. (The commands
/// for saving it are tried in `tests/recovery.rs`.)
fn save_code(app: &tauri::App<MockRuntime>, w: &WebviewWindow<MockRuntime>, id: &str) {
    let first = json!({"community": id, "days": 1, "uses": 1});
    let e = refused(w, "create_invite", first.clone(), "invite.save_code_first");
    assert!(e["message"].as_str().unwrap().contains("recovery code"));
    assert!(
        e["action"].as_str().unwrap().contains("saves it in Pooch"),
        "{e}"
    );
    tauri::async_runtime::block_on(async {
        let b = app.state::<Backend>();
        let c = b.community(id).await.unwrap();
        let sheet = c.code_sheet().await.unwrap();
        let answers = sheet
            .ask
            .map(|n| (n, sheet.code.group(n).to_string().into()));
        assert!(b.confirm_code(id, answers.into()).await.unwrap().heard);
    });
    ok(w, "create_invite", first);
}

/// The names of the files under `dir` with `text` in them.
fn files_holding(dir: &std::path::Path, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            // (A file may go away meanwhile, or be locked on Windows.)
            let bytes = std::fs::read(&path).unwrap_or_default();
            if bytes.windows(text.len()).any(|w| w == text.as_bytes()) {
                out.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    out
}

fn until(what: &str, mut f: impl FnMut() -> Option<Value>) -> Value {
    let limit = Instant::now() + WAIT;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < limit, "gave up waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn every_command_is_listed_built_and_allowed() {
    let cap: Value = serde_json::from_str(include_str!("../capabilities/main.json")).unwrap();
    let perms: Vec<&str> = cap["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    let build = include_str!("../build.rs");
    for c in COMMANDS {
        let allow = format!("allow-{}", c.replace('_', "-"));
        assert!(perms.contains(&allow.as_str()), "{allow} not in capability");
        assert!(build.contains(&format!("\"{c}\"")), "{c} not in build.rs");
    }
    // Nothing else: our own commands, plus listening to events.
    let extra: Vec<&&str> = perms
        .iter()
        .filter(|p| {
            !COMMANDS
                .iter()
                .any(|c| **p == format!("allow-{}", c.replace('_', "-")))
        })
        .collect();
    assert_eq!(
        extra,
        [&"core:event:allow-listen", &"core:event:allow-unlisten"]
    );
    assert_eq!(cap["windows"], json!(["main"]));
    let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(conf["app"]["withGlobalTauri"], false);
    assert_eq!(conf["app"]["security"]["freezePrototype"], true);
}

/// The whole policy, rule by rule, on every platform: only the app's own
/// things, plus one source for pictures people send (spike 9). It has two
/// spellings, because Windows' webview sees a custom scheme as
/// `http://<scheme>.localhost`.
#[test]
fn the_content_policy_adds_one_picture_source_and_nothing_else() {
    let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let windows: Value = serde_json::from_str(include_str!("../tauri.windows.conf.json")).unwrap();
    let scheme = pooch_desktop::files::SCHEME;
    for (conf, pictures) in [
        (&conf, format!("img-src 'self' {scheme}:")),
        (
            &windows,
            format!("img-src 'self' http://{scheme}.localhost"),
        ),
    ] {
        let security = &conf["app"]["security"];
        let rules: Vec<&str> = security["csp"].as_str().unwrap().split("; ").collect();
        assert_eq!(
            rules,
            [
                "default-src 'self'",
                "script-src 'self'",
                "style-src 'self'",
                &pictures,
                "font-src 'self'",
                "connect-src ipc: http://ipc.localhost",
                "media-src 'none'",
                "object-src 'none'",
                "frame-src 'none'",
                "worker-src 'none'",
                "manifest-src 'none'",
                "base-uri 'none'",
                "form-action 'none'",
            ]
        );
        let dev = security["devCsp"].as_str().unwrap();
        assert!(dev.split("; ").any(|r| r == pictures), "{dev}");
    }
    // The Windows file changes the policies and nothing else.
    let extra = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(extra(&windows), ["$schema", "app"]);
    assert_eq!(extra(&windows["app"]), ["security"]);
    assert_eq!(extra(&windows["app"]["security"]), ["csp", "devCsp"]);
}

/// On macOS, files people send get the system's "from the internet" mark
/// because the app asks for it here (spike 9), and the question about the
/// local network says what it is for. Nothing else is set.
#[test]
fn the_mac_app_marks_what_it_saves_and_says_why_it_needs_the_network() {
    let plist: String = include_str!("../Info.plist").split_whitespace().collect();
    assert!(
        plist.contains("<key>LSFileQuarantineEnabled</key><true/>"),
        "{plist}"
    );
    let why = plist.split_once("<key>NSLocalNetworkUsageDescription</key><string>");
    let why = why.unwrap().1.split_once("</string>").unwrap().0;
    assert!(why.contains("homenetwork"), "{why}");
    assert_eq!(plist.matches("<key>").count(), 2, "{plist}");
    // Signed ad hoc: unsigned, macOS calls it damaged.
    let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert_eq!(conf["bundle"]["macOS"], json!({"signingIdentity": "-"}));
}

/// Attaches a file as the window does: a start, slices of bytes with the
/// place in headers, and a look at it.
fn attach(w: &WebviewWindow<MockRuntime>, id: &str, name: &str, bytes: &[u8]) -> (String, Value) {
    let handle = ok(
        w,
        "attach_start",
        json!({"community": id, "name": name, "size": bytes.len()}),
    );
    let handle = handle.as_str().unwrap().to_string();
    for (i, slice) in bytes.chunks(1000).enumerate() {
        let mut headers = tauri::http::HeaderMap::new();
        headers.insert("attach", handle.parse().unwrap());
        headers.insert("offset", (i * 1000).into());
        get_ipc_response(
            w,
            InvokeRequest {
                cmd: "attach_data".into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: pooch_desktop::DEV_URL.parse().unwrap(),
                body: InvokeBody::Raw(slice.to_vec()),
                headers,
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .unwrap();
    }
    let check = ok(
        w,
        "attach_check",
        json!({"community": id, "attach": handle}),
    );
    (handle, check)
}

fn picture() -> Vec<u8> {
    let p = image::RgbImage::from_fn(90, 60, |x, y| image::Rgb([x as u8, y as u8, 200]));
    let mut out = std::io::Cursor::new(Vec::new());
    p.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn files_over_ipc_and_the_picture_scheme() {
    use tauri::async_runtime::block_on;
    use tauri::http::{Method, StatusCode};

    let dir = tempfile::tempdir().unwrap();
    let (app, w) = app(&dir.path().join("owner"));
    let created = ok(
        &w,
        "create_community",
        json!({"name": "Pack", "history": true, "yourName": "Ana"}),
    );
    let id = created["community"]["info"]["id"].as_str().unwrap();
    let general = until("#general", || {
        ok(&w, "channels", json!({"community": id}))
            .as_array()?
            .iter()
            .find(|c| c["label"] == "#general" && c["keys_ready"] == true)
            .cloned()
    });
    let g = general["id"].as_str().unwrap();

    // The limits, before anything is read.
    let limits = ok(&w, "hosting_status", json!({"community": id}))["file_limits"].clone();
    assert_eq!(limits["max_file"], 100 * 1024 * 1024);
    assert_eq!(limits["max_total"], 10_u64 * 1024 * 1024 * 1024);
    let start = |size: u64| json!({"community": id, "name": "big.bin", "size": size});
    refused(
        &w,
        "attach_start",
        start(100 * 1024 * 1024 + 1),
        "file.too_big",
    );
    refused(&w, "attach_start", start(0), "file.empty");
    ok(
        &w,
        "set_file_limits",
        json!({"community": id, "maxFile": 2 * 1024 * 1024, "maxTotal": 50 * 1024 * 1024}),
    );
    until("the new limit", || {
        call(&w, "attach_start", start(2 * 1024 * 1024 + 1))
            .err()
            .filter(|e| e["code"] == "file.too_big")
    });

    // The public address, after opening the ports by hand.
    let enter = |a: serde_json::Value| json!({"community": id, "address": a});
    for no in ["192.168.1.20", "home.example.org"] {
        refused(&w, "set_public_address", enter(json!(no)), "input.cannot");
    }
    let kept = || {
        let st = ok(&w, "hosting_status", json!({"community": id}));
        st["hosting"]["reach"]["public_address"].clone()
    };
    ok(&w, "set_public_address", enter(json!("81.2.3.4")));
    assert_eq!(kept(), "81.2.3.4");
    ok(&w, "set_public_address", enter(json!(null)));
    assert_eq!(kept(), json!(null));

    // A picture and a document.
    let png = picture();
    let (a, check) = attach(&w, id, "../my cat.png", &png);
    assert_eq!(check["name"], "my cat.png");
    assert_eq!(
        (&check["picture"], &check["cleanable"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(check["warning"], Value::Null);
    assert_eq!(check.get("preview"), None);
    let (b, check) = attach(&w, id, "plan.pdf", b"%PDF-1.7\nnot much of one");
    assert_eq!(check["picture"], false);
    assert!(
        check["warning"]
            .as_str()
            .unwrap()
            .contains("where it was taken")
    );
    refused(
        &w,
        "attach_preview",
        json!({"attach": b}),
        "app.not_attached",
    );
    // One that is taken out again.
    let (c, _) = attach(&w, id, "no.txt", b"no");
    ok(&w, "attach_remove", json!({"attach": c}));
    refused(
        &w,
        "attach_check",
        json!({"community": id, "attach": c}),
        "app.not_attached",
    );

    ok(
        &w,
        "post_files",
        json!({"community": id, "channel": g, "message": {"text": ""}, "files": [
            {"attach": a, "keep_original": false, "alt": "a cat"},
            {"attach": b, "keep_original": false, "alt": ""},
        ]}),
    );
    // Queued: the copies are gone.
    refused(
        &w,
        "attach_check",
        json!({"community": id, "attach": a}),
        "app.not_attached",
    );
    let attaching = dir.path().join("owner").join("attaching");
    // (Only the oversized file that was let in before the limit changed,
    // if it was, is still being attached.)
    for left in std::fs::read_dir(&attaching).unwrap() {
        assert_eq!(left.unwrap().metadata().unwrap().len(), 0);
    }
    let msg = until("the message with its files", || {
        let p = ok(
            &w,
            "messages",
            json!({"community": id, "channel": g, "before": null, "limit": 50}),
        );
        p["messages"]
            .as_array()?
            .iter()
            .find(|m| m["files"].as_array().is_some_and(|f| f.len() == 2))
            .cloned()
    });
    assert_eq!(msg["files"][0]["alt"], "a cat");
    assert_eq!(msg["files"][1]["name"], "plan.pdf");
    let m = msg["id"].as_str().unwrap();

    // The picture scheme.
    let backend = app.state::<Backend>();
    let get = |path: String| block_on(pooch_desktop::files::answer(&backend, &Method::GET, &path));
    let full = get(format!("/{id}/{m}/0/full"));
    assert_eq!(full.status(), StatusCode::OK);
    assert_eq!(full.headers()["content-type"], "image/png");
    assert_eq!(full.headers()["x-content-type-options"], "nosniff");
    assert_eq!(full.body(), &png);
    let preview = get(format!("/{id}/{m}/0/preview"));
    assert_eq!(preview.status(), StatusCode::OK);
    let mime = preview.headers()["content-type"].to_str().unwrap();
    assert!(["image/png", "image/jpeg"].contains(&mime), "{mime}");
    // Not a picture, no such file, another community, another method.
    for path in [
        format!("/{id}/{m}/1/full"),
        format!("/{id}/{m}/2/full"),
        format!("/{}/{m}/0/full", "0".repeat(64)),
        format!("/{id}/{}/0/full", "0".repeat(64)),
        "/etc/passwd".into(),
    ] {
        let r = get(path.clone());
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(r.body().is_empty(), "{path}");
    }
    let r = block_on(pooch_desktop::files::answer(
        &backend,
        &Method::POST,
        &format!("/{id}/{m}/0/full"),
    ));
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);

    // Saving (into a folder of the test's own; the command always uses
    // Downloads, so over IPC only a refusal is checked).
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let mref = pooch_client::MessageRef::Id(m.into());
    let s1 = block_on(backend.save_file(id, &mref, 0, &out)).unwrap();
    let s2 = block_on(backend.save_file(id, &mref, 0, &out)).unwrap();
    assert_eq!(s1.name, "my cat.png");
    assert_ne!(s1.name, s2.name);
    assert_eq!(std::fs::read(out.join(&s2.name)).unwrap(), png);
    let wrong = json!({"community": id, "message": {"id": "0".repeat(64)}, "index": 0});
    assert!(call(&w, "save_file", wrong).is_err());
    ok(
        &w,
        "stop_file",
        json!({"community": id, "message": {"id": m}, "index": 0}),
    );

    // Agents only.
    let me = created["community"]["me"]["person"]["id"].as_str().unwrap();
    let e = call(
        &w,
        "set_agent_files",
        json!({"community": id, "member": me, "allowed": true}),
    )
    .expect_err("files for a person");
    assert!(e["message"].as_str().unwrap().contains("agent"), "{e}");

    block_on(app.state::<Backend>().shutdown());
}

/// Spike 12: a thread, its task and the board's data, with the shapes the
/// window reads (`src/lib/types.ts`).
#[test]
fn threads_and_tasks_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let (app, w) = app(dir.path());
    let created = ok(
        &w,
        "create_community",
        json!({"name": "Pack", "history": true, "yourName": "Ana"}),
    );
    let id = created["community"]["info"]["id"].as_str().unwrap();
    let general = created["community"]["channels"][0]["id"].as_str().unwrap();
    let me = created["community"]["me"]["person"]["id"].as_str().unwrap();
    let message = json!({"text": "Paint the shed?"});
    let sent = ok(
        &w,
        "post",
        json!({"community": id, "channel": general, "message": message}),
    );
    // On a message that may not have been sent yet.
    let started = ok(
        &w,
        "start_thread",
        json!({"community": id, "channel": general, "root": {"pending": sent["item"]}, "title": " The  shed "}),
    );
    assert_eq!(started["thread"]["title"], "The shed");
    assert_eq!(started["thread"]["task"], Value::Null);
    let thread = started["thread"]["id"].as_str().unwrap();
    let change = json!({"status": "blocked", "assignee": me, "due": "2027-01-05"});
    ok(
        &w,
        "update_task",
        json!({"community": id, "thread": thread, "change": change}),
    );
    let all = ok(&w, "threads", json!({"community": id, "channel": general}));
    let task = &all[0]["task"];
    assert_eq!(task["status"], "blocked");
    assert_eq!(task["assignee"]["id"], me);
    assert_eq!(task["due"], "2027-01-05");
    let who = ok(&w, "readers", json!({"community": id, "channel": thread}));
    assert_eq!(who.as_array().unwrap().len(), 1);
    let page = ok(
        &w,
        "messages",
        json!({"community": id, "channel": thread, "before": null, "limit": 50}),
    );
    assert_eq!(page["channel"]["kind"], "thread");
    assert_eq!(page["channel"]["parent"], general);
    tauri::async_runtime::block_on(app.state::<Backend>().shutdown());
}

/// Spike 11: searching, going to a message, and downloaded files, with
/// the shapes the window reads (`src/lib/types.ts`).
#[test]
fn search_and_kept_files_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let (app, w) = app(dir.path());
    let created = ok(
        &w,
        "create_community",
        json!({"name": "Pack", "history": true, "yourName": "Ana"}),
    );
    let id = created["community"]["info"]["id"].as_str().unwrap();
    let general = created["community"]["channels"][0]["id"].as_str().unwrap();
    let post = |text: &str| {
        let message = json!({"text": text});
        let args = json!({"community": id, "channel": general, "message": message});
        ok(&w, "post", args);
    };
    for i in 0..5 {
        post(&format!("Crème number {i}"));
    }
    let search = |query: Value| ok(&w, "search", json!({"community": id, "query": query}));
    let page = until("the messages", || {
        let p = search(json!({"text": "creme", "limit": 2}));
        (p["found"] == 5).then_some(p)
    });
    assert_eq!(page["searched"], true);
    assert_eq!(page["missing"], false);
    let hit = &page["hits"][0];
    assert_eq!(hit["text"][0], json!({"text": "Crème", "hit": true}));
    assert_eq!(
        hit["channel"],
        json!({"id": general, "label": "#general", "parent": null})
    );
    let next = search(json!({"text": "creme", "limit": 2, "before": page["next"]}));
    assert_eq!(next["hits"][0]["text"][1]["text"], " number 2");
    let unclear = search(json!({"text": "creme from:zoe", "limit": 2}));
    assert_eq!(unclear["searched"], false);
    let f = &unclear["filters"][0];
    assert_eq!((&f["kind"], &f["rest"]), (&json!("from"), &json!("creme")));

    let near = |after: bool| {
        let args = json!({
            "community": id, "channel": general, "message": next["hits"][0]["id"],
            "after": after, "limit": 2,
        });
        ok(&w, "messages_near", args)
    };
    let around = near(false);
    assert_eq!(around["messages"][1]["text"], "Crème number 2");
    assert_eq!(around["more_after"], true);
    assert_eq!(near(true)["messages"][0]["text"], "Crème number 3");

    let kept = ok(&w, "kept_files", json!({"community": id}));
    assert_eq!(kept, json!({"used": 0, "limit": 2_147_483_648_u64}));
    let args = json!({"community": id, "limit": 1_073_741_824_u64});
    assert_eq!(ok(&w, "set_kept_limit", args)["limit"], 1_073_741_824_u64);
    refused(
        &w,
        "set_kept_limit",
        json!({"community": id, "limit": 1}),
        "input.cannot",
    );
    ok(&w, "clear_files", json!({"community": id}));

    // Closing asks while files wait to be sent, unless the window hangs. Two
    // presses at once (a double click) don't show that it does.
    let hangs = || std::thread::sleep(std::time::Duration::from_millis(2100));
    let backend = app.state::<Backend>();
    assert!(!backend.ask_before_closing());
    ok(&w, "set_unsent", json!({"unsent": true}));
    assert!(backend.ask_before_closing());
    ok(&w, "set_unsent", json!({"unsent": true}));
    assert!(backend.ask_before_closing(), "asks each time");
    assert!(backend.ask_before_closing(), "a double click");
    hangs();
    assert!(!backend.ask_before_closing(), "the window didn't react");
    ok(&w, "set_unsent", json!({"unsent": false}));
    assert!(!backend.ask_before_closing());

    // No icon in the tray (Linux). This used to close at once; but where the
    // window manager closes windows with a shortcut, that took a community
    // offline without a word. So a host is asked, each time.
    use pooch_desktop::tray::Press;
    assert_eq!(backend.press_x(false), Press::Asked, "it hosts");
    ok(&w, "set_unsent", json!({"unsent": false}));
    assert_eq!(backend.press_x(false), Press::Asked, "asks each time");
    assert_eq!(backend.press_x(false), Press::Asked, "a double click");
    hangs();
    assert_eq!(
        backend.press_x(false),
        Press::Close,
        "a window that hangs can still be closed"
    );
    ok(&w, "set_unsent", json!({"unsent": false}));
    ok(&w, "stop_hosting", json!({"community": id}));
    assert_eq!(backend.press_x(false), Press::Close, "hosts nothing");
    ok(&w, "start_hosting", json!({"community": id}));
    ok(&w, "set_unsent", json!({"unsent": false}));

    // X, with an icon in the tray: asked until it is chosen.
    assert_eq!(backend.press_x(true), Press::Asked);
    ok(&w, "set_unsent", json!({"unsent": false}));
    assert_eq!(backend.press_x(true), Press::Asked, "asks each time");
    hangs();
    assert_eq!(
        backend.press_x(true),
        Press::Close,
        "the window didn't react"
    );
    ok(&w, "set_unsent", json!({"unsent": true}));
    ok(&w, "set_prefs", json!({"value": {"onClose": "keep"}}));
    assert_eq!(backend.press_x(true), Press::Hide);
    assert_eq!(
        backend.press_x(false),
        Press::Asked,
        "never without an icon"
    );
    ok(&w, "set_unsent", json!({"unsent": true}));
    ok(&w, "set_prefs", json!({"value": {"onClose": "close"}}));
    assert_eq!(backend.press_x(true), Press::Asked, "about the files");
    ok(&w, "set_unsent", json!({"unsent": false}));
    assert_eq!(backend.press_x(true), Press::Close);
    // There is no icon here, so the window stays where it is.
    assert_eq!(ok(&w, "app_info", json!({}))["tray"], false);
    assert_eq!(ok(&w, "hide_window", json!({})), false);
    ok(&w, "set_prefs", json!({"value": {}}));
    ok(&w, "close_window", json!({}));
    tauri::async_runtime::block_on(backend.shutdown());
}

/// Spike 10: every moderation command, with the shapes the window reads
/// (`src/lib/types.ts`).
#[test]
fn moderation_over_ipc() {
    use tauri::async_runtime::block_on;

    let dir = tempfile::tempdir().unwrap();
    let (app, w) = app(&dir.path().join("owner"));
    let created = ok(
        &w,
        "create_community",
        json!({"name": "Pack", "history": true, "yourName": "Ana"}),
    );
    let id = created["community"]["info"]["id"].as_str().unwrap();
    let me = created["community"]["me"]["person"]["id"].as_str().unwrap();
    let nothing = json!({"remove": false, "ban": false, "unban": false, "roles": []});
    assert_eq!(created["community"]["me"]["can"], nothing);
    let invite = |w: &WebviewWindow<MockRuntime>| {
        ok(
            w,
            "create_invite",
            json!({"community": id, "days": 1, "uses": null}),
        )["link"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (bob_app, bw) = self::app(&dir.path().join("bob"));
    save_code(&app, &w, id);
    let old = invite(&w);
    let snap = ok(
        &bw,
        "join_community",
        json!({"link": old, "yourName": "Bob"}),
    );
    let bob = snap["me"]["person"]["id"].as_str().unwrap();
    let about = |w: &WebviewWindow<MockRuntime>, who: &str| {
        ok(w, "members", json!({"community": id}))
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["person"]["id"] == who)
            .cloned()
    };
    let seen = until("Bob", || about(&w, bob).filter(|m| m["handle"] == "Bob"));
    assert_eq!(
        seen["can"],
        json!({"remove": true, "ban": true, "unban": false, "roles": ["mod", "admin"]})
    );
    // Whoever runs the community's own server isn't a person to act on: it
    // isn't in the list at all.
    assert_eq!(
        ok(&w, "members", json!({"community": id}))
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let who = json!({"community": id, "member": bob});

    // An ordinary member is refused, whatever the window sends.
    let owner = json!({"community": id, "member": me});
    let on_owner = |extra: Value| {
        let mut a = owner.clone();
        a.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        a
    };
    for (cmd, args) in [
        ("remove_member", on_owner(json!({"linksOff": false}))),
        (
            "ban_member",
            on_owner(json!({"delete": "all", "linksOff": true})),
        ),
        ("set_role", on_owner(json!({"role": "member"}))),
        ("banned", json!({"community": id})),
        ("moderation_log", json!({"community": id})),
        ("turn_off_links", json!({"community": id})),
    ] {
        let e = call(&bw, cmd, args).expect_err(cmd);
        assert!(!e["message"].as_str().unwrap().is_empty(), "{cmd}: {e}");
        assert!(!e.to_string().contains('`'), "{cmd}: {e}");
    }

    // Roles, which Bob's app hears about.
    let m = ok(
        &w,
        "set_role",
        json!({"community": id, "member": bob, "role": "mod"}),
    );
    assert_eq!(m["role"], "mod");
    until("Bob to be a moderator", || {
        ok(&bw, "channels", json!({"community": id}))
            .as_array()?
            .iter()
            .find(|c| c["can_moderate"] == true)
            .cloned()
    });
    assert!(
        call(
            &w,
            "set_role",
            json!({"community": id, "member": bob, "role": "owner"})
        )
        .is_err()
    );

    // Removed: Bob's app says so, and it isn't "offline".
    let m = ok(
        &w,
        "remove_member",
        json!({"community": id, "member": bob, "linksOff": false}),
    );
    assert_eq!(
        (&m["role"], &m["banned"]),
        (&json!("removed"), &json!(false))
    );
    let ended = |how: &'static str| {
        until(how, || {
            Some(ok(&bw, "connection", json!({"community": id})))
                .filter(|c| c["state"] == "ended" && c["how"] == how)
        })
    };
    let e = ended("removed");
    assert!(!e["message"].as_str().unwrap().is_empty());
    ok(&bw, "check_again", json!({"community": id}));
    ended("removed");
    refused(
        &bw,
        "rejoin",
        json!({"community": id, "link": old}),
        "invite.before_removal",
    );
    refused(
        &bw,
        "rejoin",
        json!({"community": id, "link": " "}),
        "app.no_link",
    );
    let back = ok(&bw, "rejoin", json!({"community": id, "link": invite(&w)}));
    assert_eq!(back["me"]["person"]["id"], bob, "the same Bob");
    until("Bob back in", || {
        Some(ok(&bw, "connection", json!({"community": id}))).filter(|c| c["state"] == "online")
    });

    // Banned, with everything that goes with it.
    until("Bob back as a member", || {
        about(&w, bob).filter(|m| m["role"] == "member")
    });
    let m = ok(
        &w,
        "ban_member",
        json!({"community": id, "member": bob, "delete": "week", "linksOff": true}),
    );
    assert_eq!(
        (&m["banned"], &m["can"]["unban"]),
        (&json!(true), &json!(true))
    );
    ended("banned");
    let links = until("the links to be off", || {
        Some(ok(&w, "links_off", json!({"community": id}))).filter(|l| l["state"] == "done")
    });
    assert!(links["count"].as_u64().unwrap() >= 1, "{links}");
    until("the clean-up to end", || {
        (ok(&w, "clean_ups", json!({"community": id})) == json!([])).then_some(json!(1))
    });
    ok(&w, "stop_clean_up", who.clone());
    let list = ok(&w, "banned", json!({"community": id}));
    assert_eq!(list[0]["member"]["person"]["id"], bob);
    assert_eq!(list[0]["by"]["id"], me);
    assert!(list[0]["ts"].is_u64());
    // "Join with a link" knows that this is the community Bob was in.
    refused(
        &bw,
        "join_community",
        json!({"link": invite(&w), "yourName": null}),
        "member.banned",
    );

    // Unbanned, that same way lets him in.
    let m = ok(&w, "unban_member", who.clone());
    assert_eq!(m["banned"], false);
    assert_eq!(ok(&w, "banned", json!({"community": id})), json!([]));
    // (The server may hear of it a moment after Ana's app does, and Bob's
    // app asks once each time.)
    until("Bob to be told he was removed, not banned", || {
        ok(&bw, "check_again", json!({"community": id}));
        std::thread::sleep(Duration::from_millis(500));
        Some(ok(&bw, "connection", json!({"community": id})))
            .filter(|c| c["state"] == "ended" && c["how"] == "removed")
    });
    let back = ok(
        &bw,
        "join_community",
        json!({"link": invite(&w), "yourName": null}),
    );
    assert_eq!(back["me"]["person"]["id"], bob);

    until("Bob in Ana's list again", || {
        about(&w, bob).filter(|m| m["role"] == "member")
    });

    // Nothing waits for the owner here; the log has it all, newest first.
    assert_eq!(ok(&w, "reviews", json!({"community": id})), json!([]));
    let e = call(
        &w,
        "decide_review",
        json!({"community": id, "member": bob, "uphold": true}),
    )
    .expect_err("nothing to decide");
    assert!(e["message"].as_str().unwrap().contains("waiting"), "{e}");
    let log = ok(&w, "moderation_log", json!({"community": id}));
    let did: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["action"].as_str().unwrap())
        .collect();
    assert_eq!(did, ["lifted the ban on", "banned", "removed", "made"]);
    for part in ["id", "ts", "by", "target", "detail"] {
        assert!(!log[0][part].is_null(), "{part}: {log}");
    }
    // The same as quiet lines in the main channel, for everybody.
    let lines = ok(
        &w,
        "people_lines",
        json!({"community": id, "channel": "general"}),
    );
    let said: Vec<&str> = lines
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["what"]["kind"].as_str().unwrap())
        .collect();
    for kind in ["joined", "role", "removed", "banned", "unbanned"] {
        assert!(said.contains(&kind), "{kind}: {said:?}");
    }

    block_on(async {
        bob_app.state::<Backend>().shutdown().await;
        app.state::<Backend>().shutdown().await;
    });
}

#[test]
fn commands_map_to_the_client_over_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let (app, w) = app(&dir.path().join("owner"));

    // A fresh start.
    let info = ok(&w, "app_info", json!({}));
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["prefs"], json!({}));
    assert_eq!(ok(&w, "list_communities", json!({})), json!([]));

    // Plain-words refusals from the app layer.
    refused(
        &w,
        "create_community",
        json!({"name": "   ", "history": true}),
        "app.bad_name",
    );
    refused(
        &w,
        "open_community",
        json!({"community": "nope"}),
        "app.not_open",
    );
    refused(&w, "join_community", json!({"link": "  "}), "app.no_link");
    // ... and from the core, unchanged in meaning.
    let e = refused(
        &w,
        "join_community",
        json!({"link": "https://pooch.chat/i#not-a-real-invite"}),
        "invite.damaged",
    );
    assert!(!e["message"].as_str().unwrap().contains("CBOR"), "{e}");

    // Start a community: it hosts itself (this computer only, in tests).
    refused(
        &w,
        "create_community",
        json!({"name": "Pack", "history": true, "yourName": "a\u{202E}b"}),
        "input.cannot",
    );
    let created = ok(
        &w,
        "create_community",
        json!({"name": "Pack", "history": true, "yourName": "Ana"}),
    );
    assert_eq!(created["community"]["me"]["profile_name"], "Ana");
    assert_eq!(created["community"]["me"]["handle"], "Ana");
    let id = created["community"]["info"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(created["community"]["info"]["name"], "Pack");
    assert_eq!(created["community"]["me"]["role"], "owner");
    assert_eq!(created["hosting"]["running"], true);
    assert_eq!(created["hosting"]["reach"]["case"], "this_computer");
    let listed = ok(&w, "list_communities", json!({}));
    assert_eq!(listed[0]["id"], id.as_str());
    assert_eq!(listed[0]["hosted_here"], true);
    let snap = ok(&w, "open_community", json!({"community": id}));
    assert_eq!(snap["info"]["id"], id.as_str());
    let me = snap["me"]["person"]["id"].as_str().unwrap().to_string();

    let general = until("#general", || {
        ok(&w, "channels", json!({"community": id}))
            .as_array()?
            .iter()
            .find(|c| c["label"] == "#general" && c["keys_ready"] == true)
            .cloned()
    });
    let g = general["id"].as_str().unwrap().to_string();
    until("online", || {
        (ok(&w, "connection", json!({"community": id}))["state"] == "online").then_some(json!(1))
    });
    let st = until("the host sees us", || {
        let st = ok(&w, "hosting_status", json!({"community": id}));
        st["online"]
            .as_array()?
            .iter()
            .any(|o| o == me.as_str())
            .then_some(st)
    });
    assert_eq!(st["hosting"]["running"], true);

    // Post, read, edit, react, delete.
    let sent = ok(
        &w,
        "post",
        json!({"community": id, "channel": g, "message": {"text": "helo"}}),
    );
    assert_eq!(sent["kind"], "message");
    let msg = until("the post", || {
        ok(
            &w,
            "messages",
            json!({"community": id, "channel": g, "before": null, "limit": 50}),
        )["messages"]
            .as_array()?
            .iter()
            .find(|m| m["text"] == "helo")
            .cloned()
    });
    let mid = msg["id"].as_str().unwrap().to_string();
    assert_eq!(msg["mine"], true);
    let target = json!({"id": mid});
    ok(
        &w,
        "edit",
        json!({"community": id, "channel": g, "target": target, "text": "hello"}),
    );
    let r = ok(
        &w,
        "react",
        json!({"community": id, "channel": g, "target": target, "emoji": "👍", "on": true}),
    );
    assert_eq!(
        (r["kind"].as_str(), r["reaction_on"].as_bool()),
        (Some("reaction"), Some(true))
    );
    until("the edit and reaction", || {
        let p = ok(
            &w,
            "messages",
            json!({"community": id, "channel": g, "before": null, "limit": 50}),
        );
        p["messages"]
            .as_array()?
            .iter()
            .find(|m| {
                m["id"] == mid.as_str() && m["edited"] == true && m["reactions"][0]["emoji"] == "👍"
            })
            .cloned()
    });
    refused(
        &w,
        "post",
        json!({"community": id, "channel": g, "message": {"text": "x".repeat(4001)}}),
        "app.too_long",
    );
    ok(
        &w,
        "delete_message",
        json!({"community": id, "channel": g, "target": target}),
    );
    until("the delete", || {
        ok(
            &w,
            "messages",
            json!({"community": id, "channel": g, "before": null, "limit": 50}),
        )["messages"]
            .as_array()?
            .iter()
            .find(|m| m["id"] == mid.as_str() && m["deleted"] == true)
            .cloned()
    });

    // Channels.
    let ops = ok(
        &w,
        "create_channel",
        json!({"community": id, "name": "#ops", "restricted": true}),
    );
    assert_eq!(
        (ops["kind"].as_str(), ops["name"].as_str()),
        (Some("restricted"), Some("ops"))
    );
    let ops_id = ops["id"].as_str().unwrap().to_string();
    let renamed = ok(
        &w,
        "rename_channel",
        json!({"community": id, "channel": ops_id, "name": "operations"}),
    );
    assert_eq!(renamed["label"], "#operations");
    let e = refused(
        &w,
        "create_channel",
        json!({"community": id, "name": "operations", "restricted": false}),
        "input.cannot",
    );
    assert!(!e["action"].as_str().unwrap().contains('`'), "{e}");

    // An invite, with its limits in plain numbers; someone joins with it.
    save_code(&app, &w, &id);
    let inv = ok(
        &w,
        "create_invite",
        json!({"community": id, "days": 3, "uses": 1}),
    );
    assert!(
        inv["link"]
            .as_str()
            .unwrap()
            .starts_with("https://pooch.chat/i#")
    );
    assert_eq!(
        (inv["days"].as_u64(), inv["uses"].as_u64()),
        (Some(3), Some(1))
    );
    let bob_sink: Sink = Arc::new(|_| {});
    let bob = Backend::new(Some(&dir.path().join("bob")), true, bob_sink).unwrap();
    let bob_snap =
        tauri::async_runtime::block_on(bob.join(inv["link"].as_str().unwrap(), Some("Bob")))
            .unwrap();
    let bob_id = bob_snap.me.person.id.clone();
    let bob_m = until("bob in the member list, by name", || {
        ok(&w, "members", json!({"community": id}))
            .as_array()?
            .iter()
            .find(|m| m["person"]["id"] == bob_id.as_str() && m["handle"] == "Bob")
            .cloned()
    });
    let bob_handle = bob_m["handle"].as_str().unwrap().to_string();
    assert!(
        bob_m["person"]["key_name"]
            .as_str()
            .unwrap()
            .starts_with("member-")
    );
    assert!(bob_m["person"]["badge"]["emoji"].is_string());

    // Spike 7: names, nicknames, safety numbers, presence.
    let me2 = ok(
        &w,
        "set_profile",
        json!({"community": id, "name": "Ana B", "avatar": "hue:3"}),
    );
    assert_eq!(
        (me2["profile_name"].as_str(), me2["avatar"].as_str()),
        (Some("Ana B"), Some("hue:3"))
    );
    refused(
        &w,
        "set_profile",
        json!({"community": id, "name": "x".repeat(40), "avatar": null}),
        "input.cannot",
    );
    let nick = ok(
        &w,
        "set_nickname",
        json!({"community": id, "member": bob_id, "nickname": "Bobby"}),
    );
    assert_eq!(
        (nick["person"]["name"].as_str(), nick["handle"].as_str()),
        (Some("Bobby"), Some("Bob"))
    );
    ok(
        &w,
        "set_nickname",
        json!({"community": id, "member": bob_id, "nickname": null}),
    );
    let sn = ok(
        &w,
        "safety_number",
        json!({"community": id, "member": bob_id}),
    );
    assert_eq!(
        sn.as_str().unwrap(),
        tauri::async_runtime::block_on(bob.safety_number(&id, &me)).unwrap()
    );
    // Spike 14: whether it matched, and forgetting it.
    for matched in [json!(true), json!(false), json!(null)] {
        let m = ok(
            &w,
            "set_check",
            json!({"community": id, "member": bob_id, "matched": matched}),
        );
        assert_eq!(m["check"]["matched"], matched);
    }
    refused(
        &w,
        "set_check",
        json!({"community": id, "member": me, "matched": true}),
        "input.cannot",
    );
    until("bob online", || {
        ok(&w, "presence", json!({"community": id}))
            .as_array()?
            .iter()
            .find(|p| p["id"] == bob_id.as_str() && p["presence"] == "online")
            .cloned()
    });
    ok(&w, "set_idle", json!({"idle": true}));
    assert_eq!(
        ok(&w, "appears_offline", json!({"community": id})),
        json!(false)
    );
    ok(
        &w,
        "set_appear_offline",
        json!({"community": id, "hidden": true}),
    );
    assert_eq!(
        ok(&w, "appears_offline", json!({"community": id})),
        json!(true)
    );
    ok(
        &w,
        "set_appear_offline",
        json!({"community": id, "hidden": false}),
    );
    ok(&w, "set_idle", json!({"idle": false}));

    // Topics and restricting an open channel.
    let topic = ok(
        &w,
        "set_topic",
        json!({"community": id, "channel": g, "topic": "Say hi"}),
    );
    assert_eq!(topic["topic"], "Say hi");
    refused(
        &w,
        "set_topic",
        json!({"community": id, "channel": g, "topic": "a\u{200B}b"}),
        "input.cannot",
    );
    let r = ok(
        &w,
        "set_restricted",
        json!({"community": id, "channel": g, "people": []}),
    );
    assert_eq!(r["kind"], "restricted");
    let r = ok(
        &w,
        "set_restricted",
        json!({"community": id, "channel": g, "people": null}),
    );
    assert_eq!(r["kind"], "open");

    // Agent controls refuse a person; an unknown request isn't found.
    let e = call(
        &w,
        "pause_agent",
        json!({"community": id, "member": bob_id, "paused": true}),
    )
    .expect_err("pause a person");
    assert!(e["message"].as_str().unwrap().contains("agent"), "{e}");
    let e = call(
        &w,
        "mute_agent",
        json!({"community": id, "member": bob_id, "muted": true}),
    )
    .expect_err("mute a person");
    assert!(e["message"].as_str().unwrap().contains("agent"), "{e}");
    refused(
        &w,
        "answer_approval",
        json!({"community": id, "channel": g, "request": "0123456789abcdef", "approve": true}),
        "not_found",
    );
    let ops2 = ok(
        &w,
        "set_channel_members",
        json!({"community": id, "channel": ops_id, "add": [bob_handle], "remove": []}),
    );
    assert_eq!(ops2["members"].as_array().unwrap().len(), 2);
    let dm = ok(
        &w,
        "open_dm",
        json!({"community": id, "people": [bob_handle]}),
    );
    assert_eq!(dm["kind"], "dm");

    // Working offline: a post waits, and can be discarded.
    ok(&w, "set_offline", json!({"community": id, "offline": true}));
    assert_eq!(
        ok(&w, "connection", json!({"community": id}))["state"],
        "working_offline"
    );
    let q = ok(
        &w,
        "post",
        json!({"community": id, "channel": g, "message": {"text": "later"}}),
    );
    assert_eq!(q["status"]["state"], "sending");
    assert_eq!(q["status"]["waiting"], "waiting to connect");
    let item = q["item"].as_u64().unwrap();
    let queued = ok(&w, "outbox", json!({"community": id}));
    assert!(queued.as_array().unwrap().iter().any(|i| i["item"] == item));
    // Retrying something still waiting changes nothing.
    assert_eq!(
        ok(&w, "retry", json!({"community": id, "item": item})),
        Value::Null
    );
    ok(&w, "discard", json!({"community": id, "item": item}));
    assert!(
        !ok(&w, "outbox", json!({"community": id}))
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["item"] == item)
    );
    ok(
        &w,
        "set_offline",
        json!({"community": id, "offline": false}),
    );

    // Doctor, settings. (The community is open and hosted in this very
    // process.) No two findings say the same, on Windows either.
    let found = ok(&w, "doctor", json!({"fix": false}));
    let found = found.as_array().unwrap();
    assert!(found.iter().any(|f| f["code"] == "data.ok"));
    assert!(found.iter().any(|f| f["code"] == "profile.in_use"));
    let keys = if cfg!(windows) {
        "keys.not_checked"
    } else {
        "keys.ok"
    };
    let count = found.iter().filter(|f| f["code"] == keys).count();
    assert_eq!(count, 2, "{found:#?}");
    // A healthy host has no problem. (It said that a secret was missing.)
    assert!(!found.iter().any(|f| f["level"] == "problem"), "{found:#?}");
    for (i, a) in found.iter().enumerate() {
        let same = |b: &Value| a["code"] == b["code"] && a["message"] == b["message"];
        assert!(!found[i + 1..].iter().any(same), "twice: {a}");
    }
    ok(&w, "set_prefs", json!({"value": {"theme": "light"}}));
    assert_eq!(ok(&w, "get_prefs", json!({})), json!({"theme": "light"}));

    // What you muted is in one file here, owner-only, and in nothing that
    // is or could be sent: no outbox item, and no other file changed by it.
    let before = files_holding(dir.path(), "muted-marker");
    assert!(before.is_empty(), "{before:?}");
    let mine = json!({"theme": "light", "notify": {
        "dnd": 0,
        "levels": {(id.clone()): {(g): "nothing"}},
        "muted": {(id.clone()): {"muted-marker": 0}},
    }});
    let waiting = ok(&w, "outbox", json!({"community": id}));
    ok(&w, "set_prefs", json!({"value": mine}));
    assert_eq!(ok(&w, "get_prefs", json!({})), mine);
    assert_eq!(ok(&w, "outbox", json!({"community": id})), waiting);
    assert_eq!(
        files_holding(dir.path(), "muted-marker"),
        [pooch_desktop::prefs::FILE]
    );

    // What is for you, from this device: nothing yet that isn't your own.
    let list = ok(&w, "for_you", json!({"community": id, "limit": 50}));
    assert!(list.is_array(), "{list}");

    // Your devices (spike 16): this one, and nothing to tell.
    let devices = ok(&w, "my_devices", json!({"community": id}));
    assert_eq!(devices.as_array().map(Vec::len), Some(1), "{devices}");
    assert_eq!(devices[0]["this_one"], true);
    for news in [
        ok(&w, "device_news", json!({"community": id})),
        ok(
            &w,
            "answer_device_news",
            json!({"community": id, "until": 3}),
        ),
    ] {
        assert_eq!(news["items"], json!([]));
        assert_eq!(news["added"], 0);
    }

    // Hosting off and on again.
    assert_eq!(
        ok(&w, "stop_hosting", json!({"community": id}))["running"],
        false
    );
    assert_eq!(
        ok(&w, "hosting_status", json!({"community": id}))["hosting"]["running"],
        false
    );
    assert_eq!(
        ok(&w, "start_hosting", json!({"community": id}))["running"],
        true
    );

    // The window has no plugin permissions beyond events.
    assert!(call(&w, "plugin:notification|notify", json!({})).is_err());

    tauri::async_runtime::block_on(async {
        bob.shutdown().await;
        app.state::<Backend>().shutdown().await;
    });
}
