//! `pooch member check` (spike 14): comparing numbers with somebody, and
//! saying whom to be careful about.
//!
//! All of it is for the person at this computer. Whom you checked is never
//! sent, and agents can't ask for it.

use std::collections::HashMap;
use std::process::ExitCode;

use pooch_client::{Caution, CautionKind, Check, Client, MemberInfo, Person, Role};

use crate::Failure;
use crate::chat::{Open, open};
use crate::moderation::{day, nothing, sure};

/// What `pooch member check` was told.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Nothing: show the number.
    Show,
    /// `--match`.
    Match,
    /// `--no-match`.
    Differs,
    /// `--undo`.
    Undo,
}

/// Why to be careful, in a sentence.
fn caution_words(c: &Caution) -> String {
    let name = c.name.as_deref().unwrap_or("that person");
    match c.kind {
        CautionKind::Differs => {
            "You compared numbers with them, and they didn't match. They may not be who they seem."
                .into()
        }
        CautionKind::LikeChecked => {
            format!("This is not the {name} you checked. Only the name looks the same.")
        }
        CautionKind::LikeYou => {
            "This isn't you: it's somebody else whose name looks like yours.".into()
        }
        CautionKind::LikeOwner => {
            format!("This is not {name}, the owner. Only the name looks the same.")
        }
        CautionKind::LikeAdmin => {
            format!("This is not {name}, the admin. Only the name looks the same.")
        }
        CautionKind::Misleading => {
            "Part of this name looks like something Pooch says. They wrote it themselves.".into()
        }
    }
}

/// What to say beside somebody in a list: whether you compared numbers, and
/// why to be careful.
pub fn notes(m: &MemberInfo) -> Vec<String> {
    let mut out = said(m.check, m.caution.as_ref());
    if m.check_changed {
        out.push(CHANGED.into());
    }
    out
}

/// Said beside somebody you had checked (spike 17).
const CHANGED: &str = "used their recovery code since you compared numbers: compare them again, in person or on a call";

fn said(check: Option<Check>, caution: Option<&Caution>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(c) = check.filter(|c| c.matched) {
        out.push(format!("you compared numbers on {}", day(c.ts)));
    }
    if let Some(c) = caution {
        out.push(format!("careful: {}", caution_words(c)));
    }
    out
}

/// Everyone, by ID.
pub async fn everyone(c: &pooch_client::Community) -> Result<HashMap<String, MemberInfo>, Failure> {
    let all = c.members().await?;
    Ok(all.into_iter().map(|m| (m.person.id.clone(), m)).collect())
}

/// Says why to be careful about these people, if there is a reason. True if
/// there was one.
pub async fn warn<'a>(
    o: &Open,
    people: impl IntoIterator<Item = &'a Person>,
) -> Result<bool, Failure> {
    let all = everyone(&o.c).await?;
    let mut any = false;
    for m in people.into_iter().filter_map(|p| all.get(&p.id)) {
        if let Some(c) = &m.caution {
            any = true;
            println!("Careful with {}:", exactly(m));
            println!("  {}", caution_words(c));
        }
    }
    Ok(any)
}

/// Before somebody gets a role or into a restricted channel: asks if there
/// is a reason to be careful. False: leave it.
pub async fn sure_about(o: &Open, who: &[String], yes: bool) -> Result<bool, Failure> {
    let mut people = Vec::new();
    for w in who {
        // "me", or somebody who isn't found: the command itself says so.
        if let Ok(m) = o.c.find_person(w).await {
            people.push(m.person);
        }
    }
    if !warn(o, &people).await? {
        return Ok(true);
    }
    println!("  Compare numbers with them first: `pooch member check <who>`.");
    sure(yes, "Go on anyway?")
}

/// The name with the badge and an ID long enough to tell people apart.
fn exactly(m: &MemberInfo) -> String {
    let p = &m.person;
    if p.name.contains(&p.long_id) {
        format!("{} {}", p.badge.emoji, p.name)
    } else {
        format!("{} {} [{}]", p.badge.emoji, p.name, p.long_id)
    }
}

/// `pooch member check`.
pub async fn check(
    client: &Client,
    which: Option<&str>,
    who: &str,
    answer: Answer,
) -> Result<ExitCode, Failure> {
    let o = open(client, which).await?;
    let m = o.c.find_person(who).await?;
    match answer {
        Answer::Show => show(&o, &m).await?,
        Answer::Match => {
            let m = o.c.set_check(&m.person.id, Some(true)).await?;
            println!("Remembered: you compared numbers with {}.", exactly(&m));
            println!(
                "Only this computer knows. Take it back with `pooch member check {} --undo`.",
                m.person.key_name.split(' ').next().unwrap_or_default()
            );
        }
        Answer::Differs => {
            let m = o.c.set_check(&m.person.id, Some(false)).await?;
            println!("The numbers don't match for {}.", exactly(&m));
            println!(
                "  First make sure you both looked at the right person, and compare again. If the numbers still differ, this isn't the person you compared with: don't share anything private with them here, and tell the community's owner some other way (not through Pooch)."
            );
            println!("  Pooch reminds you beside their name. Only this computer knows.");
        }
        Answer::Undo if m.check.is_none() && !m.check_changed => {
            println!("You hadn't compared numbers with {}.", exactly(&m));
            return nothing(o).await;
        }
        Answer::Undo => {
            let m = o.c.set_check(&m.person.id, None).await?;
            println!(
                "Forgotten: {} doesn't count as checked any more.",
                exactly(&m)
            );
        }
    }
    o.c.close().await;
    Ok(ExitCode::SUCCESS)
}

async fn show(o: &Open, m: &MemberInfo) -> Result<(), Failure> {
    println!("{}", exactly(m));
    for n in notes(m) {
        println!("  {n}");
    }
    if m.is_you {
        println!("That's you: there is nothing to compare.");
        return Ok(());
    }
    if m.is_agent {
        println!("An agent can't compare numbers with you.");
        if let Some(owner) = &m.agent_owner {
            println!(
                "Compare them with {}, who runs it: Pooch makes sure that the agent is theirs.",
                owner.name
            );
        }
        return Ok(());
    }
    let n = o.c.safety_number(&m.person.id).await?;
    println!("\nYour number with them:\n");
    for line in n.split(' ').collect::<Vec<_>>().chunks(4) {
        println!("  {}", line.join(" "));
    }
    if m.role == Role::Removed {
        println!("\nThey aren't in the community now.");
        return Ok(());
    }
    let who = m.person.key_name.as_str();
    println!(
        "\nCompare it with the number they see for you (`pooch member check` on their side), in person or on a call where you know their voice. Not in a message here."
    );
    println!("  The same:   pooch member check {who} --match");
    println!("  Different:  pooch member check {who} --no-match");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_name_who_it_is_not() {
        let say = |kind| {
            caution_words(&Caution {
                kind,
                name: Some("Ana".into()),
            })
        };
        assert!(say(CautionKind::LikeChecked).starts_with("This is not the Ana you checked."));
        assert!(say(CautionKind::LikeOwner).contains("not Ana, the owner"));
        assert!(say(CautionKind::LikeAdmin).contains("not Ana, the admin"));
        assert!(say(CautionKind::LikeYou).contains("isn't you"));
        assert!(say(CautionKind::Differs).contains("didn't match"));
        assert!(said(None, None).is_empty());
        let mut c = Check {
            matched: true,
            ts: 1_798_329_600_000,
        };
        assert_eq!(said(Some(c), None), ["you compared numbers on 2026-12-27"]);
        c.matched = false;
        assert!(said(Some(c), None).is_empty(), "that is no check");
    }
}
