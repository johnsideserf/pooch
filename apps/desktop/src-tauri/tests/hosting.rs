//! Hosting from the app: its own connection to a server that
//! comes up later, and what is said meanwhile. Real Iroh, on localhost.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pooch_client::ConnectionStatus;
use pooch_desktop::backend::{Backend, Hosting, Sink, UiEvent};

type Heard = Arc<Mutex<Vec<UiEvent>>>;

fn app(data: &std::path::Path) -> (Backend, Heard) {
    let heard = Heard::default();
    let to = heard.clone();
    let sink: Sink = Arc::new(move |e| to.lock().unwrap().push(e));
    (Backend::new(Some(data), true, sink).unwrap(), heard)
}

fn hosting(heard: &Heard) -> Vec<Hosting> {
    let all = heard.lock().unwrap();
    let one = |e: &UiEvent| match e {
        UiEvent::Hosting { hosting, .. } => Some(hosting.clone()),
        _ => None,
    };
    all.iter().filter_map(one).collect()
}

async fn until_online(b: &Backend, id: &str, limit: Duration) -> Duration {
    let start = Instant::now();
    while b.connection(id).await.unwrap() != ConnectionStatus::Online {
        assert!(
            start.elapsed() < limit,
            "still {:?} after {limit:?}",
            b.connection(id).await.unwrap()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    start.elapsed()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn your_own_app_connects_as_soon_as_its_server_is_up() {
    let data = tempfile::tempdir().unwrap();
    let (b, heard) = app(data.path());
    let made = b.create_community("Pack", true, Some("Ana")).await.unwrap();
    let id = made.community.info.id;
    until_online(&b, &id, Duration::from_secs(30)).await;

    // As at every start of the app, the community is open before its
    // server is up. Seven seconds in, a dial is under way that will take
    // its 10 s to fail.
    b.stop_hosting(&id).await.unwrap();
    tokio::time::sleep(Duration::from_secs(9)).await;
    assert_eq!(
        b.connection(&id).await.unwrap(),
        ConnectionStatus::Offline { no_network: false }
    );
    heard.lock().unwrap().clear();
    b.start_hosting(&id).await.unwrap();
    let took = until_online(&b, &id, Duration::from_secs(30)).await;
    assert!(took < Duration::from_secs(3), "waited {took:?}");

    let said = hosting(&heard);
    assert!(said[0].starting && !said[0].running, "{said:?}");
    assert!(said[1].running && !said[1].starting, "{said:?}");
    assert_eq!(said.len(), 2, "{said:?}");
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pooch_that_is_just_closing_is_waited_for_and_another_host_is_named() {
    let data = tempfile::tempdir().unwrap();
    let (old, _) = app(data.path());
    let made = old.create_community("Pack", true, None).await.unwrap();
    let id = made.community.info.id;

    // Somebody hosts with the command meanwhile, for good.
    let (new, heard) = app(data.path());
    let e = new.start_hosting(&id).await.unwrap_err();
    assert_eq!(
        e.message,
        "Another Pooch program on this computer hosts this community."
    );
    assert_eq!(hosting(&heard).last().unwrap().problem, Some(e));

    // Closed and opened again at once: the old one needs a moment.
    let closing = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        old.shutdown().await;
    };
    let both = async { (new.open_community(&id).await, new.start_hosting(&id).await) };
    let ((), (open, hosts)) = tokio::join!(closing, both);
    open.unwrap();
    assert!(hosts.unwrap().running);
    new.shutdown().await;
}

/// The window may not show a community that it hosts: our own profile there
/// is open in another program. Whoever closes it is asked all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_closes_hears_all_that_is_hosted() {
    let data = tempfile::tempdir().unwrap();
    let (b, heard) = app(data.path());
    b.create_community("Pack", true, None).await.unwrap();
    assert_eq!(b.press_x(false), pooch_desktop::tray::Press::Asked);
    let asked = UiEvent::AskClose {
        hosting: vec!["Pack".into()],
    };
    assert!(heard.lock().unwrap().contains(&asked));
    // A page that hangs never says that it shows the question, and its clock
    // stands still. A logout that waits for it has to go on all the same.
    b.set_unsent(false);
    assert!(!pooch_desktop::tray::is_ignored(&b).await);
    assert_eq!(b.press_x(false), pooch_desktop::tray::Press::Asked);
    assert!(pooch_desktop::tray::is_ignored(&b).await);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn while_hosting_starts_everyone_who_asks_hears_that() {
    let data = tempfile::tempdir().unwrap();
    let (b, heard) = app(data.path());
    let made = b.create_community("Pack", true, None).await.unwrap();
    let id = made.community.info.id;
    b.stop_hosting(&id).await.unwrap();
    heard.lock().unwrap().clear();

    let first = b.start_hosting(&id);
    let meanwhile = async {
        while hosting(&heard).is_empty() {
            tokio::task::yield_now().await;
        }
        let again = b.start_hosting(&id).await.unwrap();
        let status = b.hosting_status(&id).await.unwrap().hosting;
        let stop = b.stop_hosting(&id).await.unwrap();
        [again, status, stop]
    };
    let (first, meanwhile) = tokio::join!(first, meanwhile);
    for h in meanwhile {
        assert!(h.starting && !h.running, "{h:?}");
    }
    assert!(first.unwrap().running);
    assert!(b.hosting_status(&id).await.unwrap().hosting.running);
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_hears_whether_the_computer_or_the_host_is_the_trouble() {
    let (home, away) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, _) = app(home.path());
    let made = host.create_community("Pack", true, None).await.unwrap();
    let id = made.community.info.id;
    // Nobody can be invited before the owner's recovery code is saved.
    let owner = host.community(&id).await.unwrap();
    let sheet = owner.code_sheet().await.unwrap();
    let answers = sheet.ask.map(|n| (n, sheet.code.group(n).to_string()));
    until_online(&host, &id, Duration::from_secs(30)).await;
    owner.confirm_code(answers.to_vec()).await.unwrap();
    let start = Instant::now();
    let link = loop {
        match host.create_invite(&id, 1, Some(1)).await {
            Ok(made) => break made.link,
            // The server hears of it in a moment.
            Err(e) => assert_eq!(e.code, "invite.save_code_first", "{e:?}"),
        }
        assert!(start.elapsed() < Duration::from_secs(30));
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    let client = pooch_client::Client::open(Some(away.path())).unwrap();
    let ben = client.join(&link, "laptop", None).await.unwrap();
    let mut events = ben.subscribe();
    // What is said until this is, without what it was called before.
    let mut until = async |want: ConnectionStatus, limit: u64| {
        let start = Instant::now();
        let mut said = Vec::new();
        while said.last() != Some(&want) {
            let left = Duration::from_secs(limit).saturating_sub(start.elapsed());
            let e = tokio::time::timeout(left, events.recv()).await;
            match e.unwrap_or_else(|_| panic!("{want:?} never came: {said:?}")) {
                Ok(pooch_client::Event::Connection { status }) => said.push(status),
                Ok(_) => {}
                Err(e) => panic!("{e}"),
            }
        }
        said
    };
    use ConnectionStatus::{Connecting, Offline, Online};
    until(Online, 30).await;

    // The Wi-Fi goes. (Pretended: the socket underneath still works, as it
    // seems to for a while when a real one goes.)
    ben.pretend_network(false).await.unwrap();
    let said = until(Offline { no_network: true }, 10).await;
    assert_eq!(said.len(), 1, "{said:?}");
    ben.pretend_network(true).await.unwrap();
    let said = until(Online, 10).await;
    assert_eq!(said.len(), 1, "{said:?}");

    // The host switches off.
    host.stop_hosting(&id).await.unwrap();
    let said = until(Offline { no_network: false }, 15).await;
    assert_eq!(said, [Connecting, Offline { no_network: false }]);
    ben.close().await;
    host.shutdown().await;
}
