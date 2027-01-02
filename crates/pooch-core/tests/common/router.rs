//! A home router that isn't there: it answers UPnP's search and calls, on
//! this computer only, and can change its public address, start anew, keep
//! silent for a while or refuse.
#![allow(dead_code)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pooch_core::reach::StandIn;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

/// An open port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub protocol: String,
    pub public: u16,
    pub client: String,
    pub inside: u16,
    pub name: String,
    pub lease: u32,
}

#[derive(Debug)]
pub struct State {
    pub address: Ipv4Addr,
    pub open: Vec<Entry>,
    /// It doesn't answer at all.
    pub silent: bool,
    /// It opens no ports.
    pub refuses: bool,
    /// It knows no time limits.
    pub permanent_only: bool,
    /// It lets a computer open and close only ports of its own, and this is
    /// the one that asks.
    pub only_for: Option<String>,
    /// Before each answer.
    pub slow: Duration,
    /// After something was closed, before it says so.
    pub slow_to_close: Duration,
    /// It never answers this.
    pub deaf_to: Option<&'static str>,
}

pub struct FakeRouter {
    pub state: Arc<Mutex<State>>,
    at: SocketAddr,
    /// How often it is asked.
    pub every: Duration,
    /// How many seconds the clock on the wall is ahead.
    ahead: Arc<AtomicU64>,
}

const SERVICE: &str = "urn:schemas-upnp-org:service:WANIPConnection:1";

impl FakeRouter {
    pub async fn new(address: [u8; 4]) -> FakeRouter {
        let state = Arc::new(Mutex::new(State {
            address: address.into(),
            open: Vec::new(),
            silent: false,
            refuses: false,
            permanent_only: false,
            only_for: None,
            slow: Duration::ZERO,
            slow_to_close: Duration::ZERO,
            deaf_to: None,
        }));
        let web = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let web_at = web.local_addr().unwrap();
        let search = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = search.local_addr().unwrap();
        let s = state.clone();
        tokio::spawn(async move {
            let mut buf = [0; 2048];
            while let Ok((_, who)) = search.recv_from(&mut buf).await {
                if s.lock().unwrap().silent {
                    continue;
                }
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nST: {SERVICE}\r\nLOCATION: http://{web_at}/root.xml\r\n\r\n"
                );
                let _ = search.send_to(answer.as_bytes(), who).await;
            }
        });
        let s = state.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = web.accept().await {
                tokio::spawn(serve(c, s.clone()));
            }
        });
        FakeRouter {
            state,
            at,
            every: Duration::from_millis(300),
            ahead: Arc::default(),
        }
    }

    pub fn now(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// For [`pooch_core::net::HostStart`].
    pub fn stand_in(&self) -> StandIn {
        StandIn {
            at: self.at,
            gateway: None,
            every: self.every,
            ahead: self.ahead.clone(),
        }
    }

    /// Another device answers a call to all, and this is the gateway.
    pub fn stand_in_beside(&self, other: &FakeRouter) -> StandIn {
        StandIn {
            at: other.at,
            gateway: Some(self.at),
            ..self.stand_in()
        }
    }

    /// The computer slept for so long: its timers stood still.
    pub fn sleep(&self, time: Duration) {
        self.ahead.fetch_add(time.as_secs(), Ordering::SeqCst);
    }

    /// The public ports that are open: the relay's and the server's.
    pub fn ports(&self) -> (Option<u16>, Option<u16>) {
        let s = self.now();
        let of = |p: &str| s.open.iter().find(|e| e.protocol == p).map(|e| e.public);
        (of("TCP"), of("UDP"))
    }
}

async fn serve(mut c: TcpStream, state: Arc<Mutex<State>>) {
    let mut got = Vec::new();
    let mut buf = [0; 4096];
    // A head, and as much as it says.
    let text = loop {
        let Ok(n @ 1..) = c.read(&mut buf).await else {
            return;
        };
        got.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&got).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let long = head
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, v)| v.trim().parse().unwrap());
            if body.len() >= long {
                break text;
            }
        }
    };
    let slow = state.lock().unwrap().slow;
    tokio::time::sleep(slow).await;
    let deaf = |s: &State| s.deaf_to.is_some_and(|a| text.contains(&format!("#{a}")));
    if state.lock().unwrap().silent || deaf(&state.lock().unwrap()) {
        return;
    }
    let (ok, body) = if text.starts_with("GET /root.xml") {
        (true, ROOT.replace("SERVICE", SERVICE))
    } else if text.starts_with("GET /schema.xml") {
        (true, schema())
    } else {
        match call(&text, &mut state.lock().unwrap()) {
            Ok((action, fields)) => (
                true,
                soap(&format!(
                    "<u:{action}Response xmlns:u=\"{SERVICE}\">{fields}</u:{action}Response>"
                )),
            ),
            Err(code) => (
                false,
                soap(&format!(
                    "<s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring>\
                     <detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\">\
                     <errorCode>{code}</errorCode><errorDescription>no</errorDescription>\
                     </UPnPError></detail></s:Fault>"
                )),
            ),
        }
    };
    if text.contains("#DeletePortMapping") {
        let slow = state.lock().unwrap().slow_to_close;
        tokio::time::sleep(slow).await;
    }
    let status = if ok {
        "200 OK"
    } else {
        "500 Internal Server Error"
    };
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = c.write_all(answer.as_bytes()).await;
}

fn soap(inner: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>{inner}</s:Body></s:Envelope>"
    )
}

const ROOT: &str = "<?xml version=\"1.0\"?><root xmlns=\"urn:schemas-upnp-org:device-1-0\">\
<device><deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>\
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType>\
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:1</deviceType>\
<serviceList><service><serviceType>SERVICE</serviceType>\
<serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId><SCPDURL>/schema.xml</SCPDURL>\
<controlURL>/control</controlURL><eventSubURL>/event</eventSubURL></service></serviceList>\
</device></deviceList></device></deviceList></device></root>";

fn schema() -> String {
    let action = |name: &str, takes: &[&str]| {
        let takes: String = takes
            .iter()
            .map(|a| format!("<argument><name>{a}</name><direction>in</direction></argument>"))
            .collect();
        format!("<action><name>{name}</name><argumentList>{takes}</argumentList></action>")
    };
    format!(
        "<?xml version=\"1.0\"?><scpd xmlns=\"urn:schemas-upnp-org:service-1-0\"><actionList>{}{}{}{}</actionList></scpd>",
        action("GetExternalIPAddress", &[]),
        action("GetGenericPortMappingEntry", &["NewPortMappingIndex"]),
        action(
            "DeletePortMapping",
            &["NewRemoteHost", "NewExternalPort", "NewProtocol"]
        ),
        action(
            "AddPortMapping",
            &[
                "NewRemoteHost",
                "NewExternalPort",
                "NewProtocol",
                "NewInternalPort",
                "NewInternalClient",
                "NewEnabled",
                "NewPortMappingDescription",
                "NewLeaseDuration",
            ]
        ),
    )
}

/// Does what is asked: the action and the fields of the answer, or an error.
fn call(text: &str, s: &mut State) -> Result<(String, String), u16> {
    let field = |name: &str| {
        let (_, rest) = text.split_once(&format!("<{name}>"))?;
        rest.split_once(&format!("</{name}>"))
            .map(|(v, _)| v.trim().to_string())
    };
    let number = |name: &str| {
        field(name)
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or(402u16)
    };
    // The header says what is asked: `"<service>#<action>"`.
    let (head, _) = text.split_once("\r\n\r\n").ok_or(401u16)?;
    let (_, rest) = head.split_once('#').ok_or(401u16)?;
    let action: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
    let fields = match action.as_str() {
        "GetExternalIPAddress" => {
            format!("<NewExternalIPAddress>{}</NewExternalIPAddress>", s.address)
        }
        "AddPortMapping" => {
            let e = Entry {
                protocol: field("NewProtocol").ok_or(402u16)?,
                public: number("NewExternalPort")? as u16,
                client: field("NewInternalClient").ok_or(402u16)?,
                inside: number("NewInternalPort")? as u16,
                name: field("NewPortMappingDescription").unwrap_or_default(),
                lease: number("NewLeaseDuration")?,
            };
            if s.refuses {
                return Err(606);
            }
            if s.only_for.as_ref().is_some_and(|a| *a != e.client) {
                return Err(606);
            }
            if s.permanent_only && e.lease != 0 {
                return Err(725);
            }
            let same = |o: &Entry| o.public == e.public && o.protocol == e.protocol;
            if s.open.iter().any(|o| same(o) && o.client != e.client) {
                return Err(718);
            }
            s.open.retain(|o| !same(o));
            s.open.push(e);
            String::new()
        }
        "DeletePortMapping" => {
            let (p, port) = (field("NewProtocol"), number("NewExternalPort")? as u16);
            let of_others = |o: &Entry| {
                let this = o.public == port && Some(&o.protocol) == p.as_ref();
                this && s.only_for.as_ref().is_some_and(|a| *a != o.client)
            };
            if s.open.iter().any(of_others) {
                return Err(606);
            }
            let before = s.open.len();
            s.open
                .retain(|o| o.public != port || Some(&o.protocol) != p.as_ref());
            if s.open.len() == before {
                return Err(714);
            }
            String::new()
        }
        "GetGenericPortMappingEntry" => {
            let n = number("NewPortMappingIndex")? as usize;
            let e = s.open.get(n).ok_or(713u16)?;
            format!(
                "<NewRemoteHost></NewRemoteHost><NewExternalPort>{}</NewExternalPort>\
                 <NewProtocol>{}</NewProtocol><NewInternalPort>{}</NewInternalPort>\
                 <NewInternalClient>{}</NewInternalClient><NewEnabled>1</NewEnabled>\
                 <NewPortMappingDescription>{}</NewPortMappingDescription>\
                 <NewLeaseDuration>{}</NewLeaseDuration>",
                e.public, e.protocol, e.inside, e.client, e.name, e.lease
            )
        }
        _ => return Err(401),
    };
    Ok((action, fields))
}
