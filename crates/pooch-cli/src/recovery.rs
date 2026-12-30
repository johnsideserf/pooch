//! `pooch recovery …` (spike 17): the code that brings your account back
//! when your devices are gone or somebody else has them.
//!
//! A code is read from the terminal or stdin, never from an argument (other
//! programs can see those), and it is printed in one place only: here, when
//! you save it.

use std::process::ExitCode;

use pooch_client::recovery::{
    CODE_GROUPS, Change, CodeReplacement, CodeSheet, CodeStatus, CodeText, Outlook, Recovering,
    RecoveryCode, Undo, code_or_why,
};
use pooch_client::{Client, Community};
use pooch_core::CoreError;
use pooch_wire::body::Role;

use crate::Failure;
use crate::chat::{CONFIRM_WAIT, Open, open, settle};
use crate::moderation::{day, nothing, sure};
use crate::ui;

/// How often the code is asked back before a command gives up.
const TRIES: usize = 3;
/// How many changes are listed before a recovery.
const SHOWN: usize = 15;
/// How many `review` lists without `--all`.
const REVIEWED: usize = 50;
/// Letters of a change's ID that are shown and have to be given.
const SHORT: usize = 8;

const LATER: &str = "The code still waits on this device, and whoever takes the device has it. Save it with `pooch recovery save`.";

const NOT_YET: &str = "You asked for a new code, and the community hasn't taken it yet. Until it has, your old code is the one that works: keep it. Pooch asks again whenever you're connected; look with `pooch recovery status`, and save the new one then with `pooch recovery save`.";

/// Two groups of a code that somebody read back.
type Answers = Vec<(usize, String)>;

/// Reads a code from the terminal or stdin.
fn ask_code(question: &str) -> Result<RecoveryCode, Failure> {
    ui::prompt(&format!("{question} (32 letters and digits):\n> "));
    let code = RecoveryCode::read_line(&mut std::io::stdin().lock());
    Ok(code_or_why(code)?)
}

/// Shows a code and where to use it.
pub fn show(code: &CodeText, address: &str, community: &str) {
    println!(
        "\nYour recovery code for {community} (whoever sees your screen sees it):\n\n  {}\n",
        code.as_str()
    );
    println!(
        "The community's address (not secret; any invite link to it works too):\n\n  {address}\n"
    );
    println!(
        "Write both down, on paper or in a password manager, not only on this device. They bring your account back if you lose your devices, or if somebody takes them over. Whoever finds the code can take your account over, so keep it like a house key.\n"
    );
}

/// Asks two groups of the code back, until they're right. `None`: not now.
pub fn ask_back(code: &CodeText, ask: [usize; 2]) -> Option<Answers> {
    for _ in 0..TRIES {
        println!("To make sure it's written down (press Enter to do this later):");
        let mut given = Answers::new();
        for n in ask {
            let typed = ui::ask_line(&format!("  Group {} of {CODE_GROUPS}: ", n + 1));
            if typed.is_empty() {
                return None;
            }
            given.push((n, typed));
        }
        if given.iter().all(|(n, typed)| code.group_is(*n, typed)) {
            return Some(given);
        }
        println!("That isn't what the code says. Look at what you wrote down.\n");
    }
    None
}

async fn save_now(c: &Community) -> Result<bool, Failure> {
    let CodeSheet { code, address, ask } = c.code_sheet().await?;
    show(&code, &address, &c.info().name);
    match ask_back(&code, ask) {
        Some(answers) => {
            c.confirm_code(answers).await?;
            println!("Saved. The code isn't on this device any more.");
            Ok(true)
        }
        None => {
            println!("{LATER}");
            Ok(false)
        }
    }
}

/// `pooch recovery status`.
pub async fn status(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let name = &o.c.info().name;
    let owner = o.c.code_is_a_must().await?;
    match o.c.code_status().await? {
        CodeStatus::None => println!("Agents have no recovery code."),
        CodeStatus::OnItsWay => println!(
            "Your new recovery code for {name} is on this device, but it hasn't caught up with the community yet. You can save the code then.\nIf you used your code here and it stays like this, run `pooch recovery use` again with the same code: it finds out what became of it."
        ),
        CodeStatus::Waiting => {
            println!("Your recovery code for {name} waits to be saved: `pooch recovery save`.");
            println!("Until then it is only on this device, and whoever takes the device has it.");
            if owner {
                println!("You're the owner: nobody can be invited before you've saved it.");
            } else {
                println!("If you don't want one: `pooch recovery skip`.");
            }
        }
        CodeStatus::Saved => {
            println!("You saved your recovery code for {name}. It isn't on this device.");
        }
        CodeStatus::Skipped => println!(
            "You chose to go without a recovery code in {name}. There can't be another.\nKeep more than one device linked (`pooch device add`)."
        ),
        CodeStatus::Elsewhere => println!(
            "You have a recovery code in {name}, but it was made on another device. `pooch recovery status` says there whether you saved it."
        ),
    }
    if o.c.code_replacement().await? == CodeReplacement::Waiting {
        println!("{NOT_YET}");
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch recovery save`.
pub async fn save(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let saved = save_now(&o.c).await?;
    if saved && o.c.code_is_a_must().await? {
        println!("You can invite people now: `pooch invite`.");
    }
    settle(o).await;
    Ok(if saved {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// `pooch recovery skip`.
pub async fn skip(client: &Client, which: Option<&str>, yes: bool) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    // The owner, and somebody who has no code to skip, are refused before
    // anything is asked.
    if !o.c.code_is_a_must().await? {
        o.c.code_sheet().await?;
        println!(
            "Without a recovery code, nothing brings you back into {} if you lose all your devices there, or if somebody takes one and removes the others.",
            o.c.info().name
        );
        println!("The code is deleted now, and there can't be another one later.");
        if !sure(yes, "Go without?")? {
            return nothing(o).await;
        }
    }
    o.c.skip_code().await?;
    println!("Deleted. Keep more than one device linked (`pooch device add`).");
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// `pooch recovery replace`.
pub async fn replace(client: &Client, which: Option<&str>) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let old = ask_code("Your recovery code now")?;
    o.c.replace_code(old).await?;
    match o.c.wait_code_replaced(CONFIRM_WAIT).await? {
        CodeReplacement::Taken => {}
        CodeReplacement::Refused => {
            return Err(CoreError::Cannot(
                "Your code was used or replaced on another device just before. Nothing was changed here.".into(),
                "Use the newest one. If that wasn't you, somebody else has your code: `pooch recovery status`.",
            )
            .into());
        }
        CodeReplacement::Waiting | CodeReplacement::None => {
            println!("{NOT_YET}");
            o.c.close().await;
            return Ok(ExitCode::FAILURE);
        }
    }
    println!("The old code is worth nothing now. The new one:");
    save_now(&o.c).await?;
    settle(o).await;
    Ok(ExitCode::SUCCESS)
}

/// The latest are the ones to look at, and they come first.
fn list(all: &[Change], more: usize) {
    for c in all.iter().take(SHOWN) {
        println!("    {}  {}  {}", day(c.when), c.by, c.what);
    }
    let more = more + all.len().saturating_sub(SHOWN);
    if more > 0 {
        println!("    ({more} earlier)");
    }
}

fn explain(l: &Outlook) {
    let you = l
        .name
        .as_deref()
        .map_or(String::new(), |n| format!("{n}, "));
    let role = match l.role {
        Some(Role::Owner) => "the owner",
        Some(Role::Admin) => "an admin",
        Some(Role::Mod) => "a moderator",
        Some(Role::Member) => "a member",
        None => "removed. With this invite link you come back as an ordinary member",
    };
    println!("The code is right. In {} you're {you}{role}.", l.community);
    if l.devices.is_empty() {
        println!("\nNo other device is on your account now.");
    } else {
        println!("\nThese won't be your devices any more. Link the ones you still have again:");
        for d in &l.devices {
            let added = d.added.map_or("your first device".into(), |ts| {
                format!("added {}", day(ts))
            });
            println!("    {}  {added}", d.id);
        }
        if l.more_devices > 0 {
            println!("    (and {} more)", l.more_devices);
        }
    }
    println!(
        "\nNothing they do from now on counts, nor what they did and the community hasn't got yet. Messages they sent before stay."
    );
    if !l.changes.is_empty() {
        println!("\nWhat your devices changed there, latest first (by their own clocks):");
        list(&l.changes, l.more_changes as usize);
        println!(
            "  All of it stays, and so does your role. If some of it wasn't you, undo it afterwards: `pooch recovery review`."
        );
    }
    println!(
        "\nThis can't be undone. The code you typed is worth nothing afterwards: you get a new one."
    );
}

/// `pooch recovery review`: what your devices changed, and undoing it.
pub async fn review(
    client: &Client,
    which: Option<&str>,
    undo: &[String],
    all: bool,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let changes = o.c.my_changes().await?;
    if !undo.is_empty() {
        // All of them have to be right before any is undone.
        let mut found = Vec::new();
        for want in undo {
            let want = want.trim().to_lowercase();
            let is = |c: &&(Change, Undo)| c.0.id.to_hex().starts_with(&want);
            let mut of = changes.iter().filter(is);
            match (of.next(), of.next()) {
                (Some(c), None) if want.len() >= SHORT => found.push(c),
                _ => {
                    return Err(CoreError::Cannot(
                        format!("None of your changes is called \"{want}\"."),
                        "Take the first column of `pooch recovery review`.",
                    )
                    .into());
                }
            }
        }
        for (c, _) in found {
            o.c.undo_change(c.id).await?;
            println!("Undone: {}", c.what);
        }
        settle(o).await;
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "What your devices changed in {}, latest first. The dates are what each device's clock said, and can be wrong or made up.\n",
        o.c.info().name
    );
    let shown = if all { changes.len() } else { REVIEWED };
    for (c, undo) in changes.iter().take(shown) {
        let can = match undo {
            Undo::Can => "can be undone".to_string(),
            Undo::Changed => "not so any more".into(),
            Undo::NotYou(why) => format!("you can't undo this: {why}"),
            Undo::Never(instead) => format!("can't be undone. {instead}"),
        };
        let id = &c.id.to_hex()[..SHORT];
        println!("{id}  {}  {}  {}", day(c.when), c.by, c.what);
        println!("{:SHORT$}  ({can})", "");
    }
    if changes.len() > shown {
        println!("({} earlier: --all)", changes.len() - shown);
    }
    if changes.iter().any(|(_, u)| *u == Undo::Can) {
        println!("\nUndo something: `pooch recovery review --undo` and the first column.");
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

/// What `pooch recovery use` was told.
pub struct Use<'a> {
    /// The community's address, or an invite link.
    pub address: Option<&'a str>,
    /// This device's name.
    pub device_name: &'a str,
    /// Don't ask.
    pub yes: bool,
}

/// `pooch recovery use`.
pub async fn use_code(
    client: &Client,
    which: Option<&str>,
    u: Use<'_>,
) -> Result<ExitCode, Failure> {
    let address = match (u.address, client.address_of(which)) {
        (Some(a), _) => a.to_string(),
        // On a computer that knows the community there's nothing to type.
        (None, Ok(a)) => a,
        (None, Err(_)) => {
            ui::ask_line("The community's address, as you wrote it down (or an invite link):\n> ")
        }
    };
    let code = ask_code("Your recovery code")?;
    println!("Asking the community…");
    let c = match client.recover(&address, &code).await? {
        Recovering::Done(c) => {
            println!("You had started this before. It is done now.");
            c
        }
        Recovering::Ready(r) => {
            explain(&r.outlook()?);
            if !sure(u.yes, "Make this your only device there?")? {
                println!("Nothing was changed, and the code still works.");
                return Ok(ExitCode::SUCCESS);
            }
            r.go(u.device_name).await?
        }
    };
    println!(
        "\nYou're back in {}. This is your only device there.",
        c.info().name
    );
    println!(
        "People who had compared numbers with you are asked to do it again: in person or on a call, not in a message."
    );
    println!(
        "If somebody else had your devices, look at what they changed: `pooch recovery review`."
    );
    match c.code_status().await? {
        CodeStatus::Waiting => {
            println!("\nThe code you typed is worth nothing now. This is your new one:");
            save_now(&c).await?;
        }
        CodeStatus::Saved => {}
        _ => println!(
            "\nThe code you typed is worth nothing now. See your new one with `pooch recovery save`."
        ),
    }
    settle(Open { c, online: true }).await;
    Ok(ExitCode::SUCCESS)
}
