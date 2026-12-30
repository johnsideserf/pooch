//! Spike 14 on the in-memory network, with real profiles: whom you compared
//! numbers with, and whom to be careful about.

#![allow(clippy::unwrap_used)]

use pooch_wire::IdentityId;
use pooch_wire::body::Role;

use crate::Core;
use crate::checks::FILE;
use crate::faces::Caution;
use crate::member::MemberCore;
use crate::memnet::MemCommunity;
use crate::moderation::BanWith;

const MAX: u32 = 4000;

struct Town {
    _dir: tempfile::TempDir,
    c: MemCommunity,
}

/// "owner" and these people, each with the name beside them.
fn town(seed: u64, owner: &str, people: &[(&str, &str)]) -> Town {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    for (who, _) in people {
        c.join(who, &link, None).unwrap();
    }
    c.settle(MAX).unwrap();
    let mut t = Town { _dir: dir, c };
    t.name("owner", owner);
    for (who, name) in people {
        t.name(who, name);
    }
    t
}

impl Town {
    fn core(&mut self, who: &str) -> &mut MemberCore {
        &mut self.c.node(who).unwrap().core
    }

    fn id(&self, who: &str) -> IdentityId {
        self.c.identity(who).unwrap()
    }

    fn name(&mut self, who: &str, name: &str) {
        self.core(who).set_profile(name, None).unwrap();
        self.settle();
    }

    fn settle(&mut self) {
        self.c.settle(MAX).unwrap();
    }

    fn role(&mut self, who: &str, role: Role) {
        let id = self.id(who);
        self.core("owner").set_role(id, role).unwrap();
        self.settle();
    }

    fn check(&mut self, me: &str, who: &str, answer: Option<bool>) {
        let id = self.id(who);
        self.core(me).set_check(id, answer).unwrap();
    }

    fn checked(&mut self, me: &str, who: &str) -> bool {
        let id = self.id(who);
        self.core(me).checks().matched(&id)
    }

    /// What `me` should be careful about with `who`.
    fn caution(&mut self, me: &str, who: &str) -> Option<Caution> {
        let id = self.id(who);
        self.core(me).caution(&id)
    }

    fn file(&self, who: &str) -> std::path::PathBuf {
        self.c.nodes[who].dir.join(FILE)
    }

    /// An agent run by `owner`, called `name`.
    fn agent(&mut self, node: &str, owner: &str, name: &str) {
        let link = self.c.invite(None).unwrap();
        let by = self.id(owner);
        self.c.join(node, &link, Some(by)).unwrap();
        let id = self.id(node);
        self.settle();
        self.core(owner).certify_agent(id, name).unwrap();
        self.settle();
    }
}

#[test]
fn a_check_follows_the_person_through_names_nicknames_devices_and_restarts() {
    let mut t = town(1401, "Jo", &[("ana", "Ana"), ("ben", "Ben")]);
    let ana = t.id("ana");
    t.check("owner", "ana", Some(true));
    assert!(t.checked("owner", "ana") && !t.checked("owner", "ben"));
    let when = t.core("owner").checks().get(&ana).unwrap();

    t.name("ana", "Queen of Spades");
    t.core("owner").set_nickname(ana, Some("Sis")).unwrap();
    assert!(t.checked("owner", "ana"));
    // Ben takes the name she had: nothing comes with it.
    t.name("ben", "Ana");
    assert!(!t.checked("owner", "ben"));

    // Another computer of hers: the numbers were about her, not about it.
    let number = t.core("owner").safety_number(&ana);
    let laptop = pooch_crypto::SigningKey::from_seed([77; 32]).public();
    t.core("ana").add_device(laptop).unwrap();
    t.settle();
    assert_eq!(t.core("owner").safety_number(&ana), number);

    t.c.restart("owner").unwrap();
    t.settle();
    assert_eq!(t.core("owner").checks().get(&ana), Some(when));
    assert!(!t.checked("owner", "ben"));

    // Undone, it stays undone.
    t.check("owner", "ana", None);
    assert!(!t.checked("owner", "ana"));
    t.c.restart("owner").unwrap();
    assert!(t.core("owner").checks().get(&ana).is_none());
}

#[test]
fn a_newcomer_with_a_checked_persons_name_is_not_the_one_you_checked() {
    let mut t = town(1402, "Jo", &[("ana", "Ana"), ("ben", "Ben")]);
    let ana = t.id("ana");
    t.check("owner", "ana", Some(true));
    assert_eq!(t.caution("owner", "ben"), None);
    // The same letters, or others that look the same.
    for name in ["Ana", "\u{410}na", "\u{1D400}na", "Ana ✅", "\u{13AA}na"] {
        t.name("ben", name);
        assert!(!t.checked("owner", "ben"), "{name}");
        assert_eq!(
            t.caution("owner", "ben"),
            Some(Caution::LikeChecked(ana)),
            "{name}"
        );
        assert_eq!(t.caution("owner", "ana"), None, "she is fine: {name}");
    }

    // Also when the real one has left.
    t.core("owner").remove_member(ana, false).unwrap();
    t.settle();
    assert_eq!(t.caution("owner", "ben"), Some(Caution::LikeChecked(ana)));

    // A name like your nickname for her, too.
    t.core("owner").set_nickname(ana, Some("Sis")).unwrap();
    t.name("ben", "S\u{456}s");
    assert_eq!(t.caution("owner", "ben"), Some(Caution::LikeChecked(ana)));

    // Comparing numbers settles it, one way or the other.
    t.check("owner", "ben", Some(true));
    assert_eq!(t.caution("owner", "ben"), None);
    t.check("owner", "ben", Some(false));
    assert_eq!(t.caution("owner", "ben"), Some(Caution::Differs));
    assert!(!t.checked("owner", "ben"));
}

#[test]
fn two_honest_people_called_ana_are_told_apart_without_a_warning() {
    let mut t = town(
        1403,
        "Jo",
        &[("ana", "Ana"), ("ann", "Ana"), ("ben", "Ben")],
    );
    for me in ["owner", "ben"] {
        for who in ["ana", "ann"] {
            assert_eq!(t.caution(me, who), None, "{me} about {who}");
            let id = t.id(who);
            assert!(t.core(me).looks_like_another(&id));
            let want = format!("Ana (member-{})", &id.to_hex()[..16]);
            assert_eq!(t.core(me).label(&id), want);
        }
    }
    // Checking both leaves both in peace; so does a nickname.
    t.check("owner", "ana", Some(true));
    assert!(t.caution("owner", "ann").is_some());
    t.check("owner", "ann", Some(true));
    assert_eq!(t.caution("owner", "ann"), None);
    assert_eq!(t.caution("owner", "ana"), None);
    t.check("owner", "ann", None);
    let ann = t.id("ann");
    t.core("owner").set_nickname(ann, Some("Ann B")).unwrap();
    assert_eq!(t.caution("owner", "ann"), None);
}

#[test]
fn a_name_like_yours_the_owners_or_an_admins() {
    let mut t = town(1404, "Jo", &[("ada", "Ada"), ("ben", "Ben"), ("cy", "Cy")]);
    let (owner, ada) = (t.id("owner"), t.id("ada"));
    t.role("ada", Role::Admin);
    assert_eq!(t.caution("cy", "ben"), None);

    t.name("ben", "J\u{43E}");
    assert_eq!(t.caution("cy", "ben"), Some(Caution::LikeOwner(owner)));
    assert_eq!(t.caution("owner", "ben"), Some(Caution::LikeYou));
    assert_eq!(t.caution("cy", "owner"), None, "the owner is the owner");

    t.name("ben", "\u{410}da");
    assert_eq!(t.caution("cy", "ben"), Some(Caution::LikeAdmin(ada)));
    assert_eq!(t.caution("cy", "ada"), None);
    // A moderator can still pose as an admin; another admin needn't.
    t.role("ben", Role::Mod);
    assert_eq!(t.caution("cy", "ben"), Some(Caution::LikeAdmin(ada)));
    t.role("ben", Role::Admin);
    assert_eq!(t.caution("cy", "ben"), None);

    // The admin's name is like yours: they aren't posing as you.
    t.name("cy", "Ada");
    assert_eq!(t.caution("cy", "ada"), None);
    assert_eq!(t.caution("ada", "cy"), Some(Caution::LikeYou));

    // Words only Pooch may say.
    for name in ["Cy (checked)", "Cy ✔", "owner-a763dc"] {
        t.name("cy", name);
        assert_eq!(t.caution("ada", "cy"), Some(Caution::Misleading), "{name}");
    }
}

#[test]
fn agents_are_not_checked_and_may_be_called_after_their_owner() {
    let mut t = town(1405, "Jo", &[("ana", "Ana"), ("ben", "Ben")]);
    t.agent("bot", "ana", "Ana");
    t.agent("spy", "ben", "Ana");
    let ana = t.id("ana");
    // Neither can be checked, nor does either check anyone.
    let bot = t.id("bot");
    let e = t.core("owner").set_check(bot, Some(true)).unwrap_err();
    assert!(e.to_string().contains("agent can't compare"), "{e}");
    let e = t.core("bot").set_check(ana, Some(true)).unwrap_err();
    assert!(e.to_string().contains("agent can't compare"), "{e}");
    let me = t.id("owner");
    let e = t.core("owner").set_check(me, Some(true)).unwrap_err();
    assert!(e.to_string().contains("nothing to compare"), "{e}");
    assert!(!t.file("owner").exists() && !t.file("bot").exists());

    t.check("owner", "ana", Some(true));
    assert_eq!(t.caution("owner", "bot"), None, "Ana runs it");
    assert_eq!(t.caution("owner", "spy"), Some(Caution::LikeChecked(ana)));
}

#[test]
fn nothing_about_a_check_leaves_this_device() {
    let mut t = town(1406, "Jo", &[("ana", "Ana"), ("ben", "Ana")]);
    let (ana, ben) = (t.id("ana"), t.id("ben"));
    let entries = t.c.host.store().len();
    let labels =
        |t: &mut Town| [ana, ben].map(|id| (t.core("owner").label(&id), t.core("owner").who(&id)));
    let before = labels(&mut t);
    t.core("owner").drain().unwrap();

    for answer in [Some(true), Some(false), None, Some(true)] {
        t.check("owner", "ana", answer);
        let sent = t.core("owner").drain().unwrap();
        assert!(sent.is_empty(), "{answer:?} sent {sent:?}");
        assert!(t.core("owner").outbox().is_empty());
    }
    t.settle();
    assert_eq!(t.c.host.store().len(), entries, "nothing was signed");
    // What others and agents read is made from names alone.
    assert_eq!(labels(&mut t), before);
    // Only the owner's own folder has it.
    assert!(t.file("owner").exists());
    for other in ["ana", "ben"] {
        assert!(!t.file(other).exists());
    }
    assert!(!t.c.host_dir.join(FILE).exists());
    // And debug output doesn't name anyone.
    let said = format!("{:?}", t.core("owner").checks());
    assert!(!said.contains(&ana.to_hex()[..6]), "{said}");
}

#[test]
fn checks_are_gone_when_your_time_in_the_community_is_over() {
    for (seed, ban) in [(1407, false), (1408, true)] {
        let mut t = town(seed, "Jo", &[("ana", "Ana"), ("ben", "Ben")]);
        let ben = t.id("ben");
        t.check("ben", "ana", Some(true));
        assert!(t.file("ben").exists());
        let saved = std::fs::read(t.file("ben")).unwrap();
        if ban {
            let with = BanWith {
                delete: None,
                links_off: false,
            };
            t.core("owner").ban_member(ben, with).unwrap();
        } else {
            t.core("owner").remove_member(ben, false).unwrap();
        }
        t.c.run_until(MAX, |c| c.nodes["ben"].core.ended().is_some())
            .unwrap();
        assert!(!t.checked("ben", "ana"));
        assert!(!t.file("ben").exists());
        let ana = t.id("ana");
        assert!(t.core("ben").set_check(ana, Some(true)).is_err());
        assert!(!t.file("ben").exists());

        // Pooch was closed before the file was gone.
        std::fs::write(t.file("ben"), saved).unwrap();
        t.c.restart("ben").unwrap();
        assert!(!t.checked("ben", "ana"));
        assert!(!t.file("ben").exists());
    }
}

#[test]
fn a_damaged_file_does_not_stop_the_app() {
    let mut t = town(1409, "Jo", &[("ana", "Ana"), ("ben", "Ben")]);
    t.check("owner", "ana", Some(true));
    std::fs::write(t.file("owner"), b"{\"version\":1,\"people\":{\"").unwrap();
    t.c.restart("owner").unwrap();
    t.settle();
    assert!(t.core("owner").checks().damaged());
    assert!(!t.checked("owner", "ana"));
    t.name("owner", "Jo Park");
    let ana = t.id("ana");
    assert_eq!(t.core("owner").label(&ana), "Ana");
    t.check("owner", "ben", Some(true));
    t.c.restart("owner").unwrap();
    assert!(!t.core("owner").checks().damaged());
    assert!(t.checked("owner", "ben") && !t.checked("owner", "ana"));
}

#[test]
fn a_name_that_could_be_two_people_is_never_guessed() {
    let mut t = town(
        1410,
        "Jo",
        &[("ana", "\u{410}na"), ("ben", "Ben"), ("cy", "Cy")],
    );
    let (ana, ben, cy) = (t.id("ana"), t.id("ben"), t.id("cy"));
    let find = |t: &mut Town, who: &str| t.core("owner").find_member(who);
    // Alone, she is found by the name people would type.
    assert_eq!(find(&mut t, "Ana").unwrap(), ana);

    t.name("ben", "Ana");
    for typed in ["Ana", "ana", "\u{410}na", "@Ana"] {
        let e = find(&mut t, typed).unwrap_err().to_string();
        for id in [ana, ben] {
            let shown = format!("(member-{})", &id.to_hex()[..16]);
            assert!(e.contains(&shown), "{typed}: {e}");
        }
        assert!(t.core("owner").find_person(typed).is_err(), "{typed}");
    }
    // Any length of ID that means one person does.
    for n in [6, 12, 16, 64] {
        let typed = format!("member-{}", &ben.to_hex()[..n]);
        assert_eq!(find(&mut t, &typed).unwrap(), ben, "{typed}");
        assert_eq!(find(&mut t, &ben.to_hex()[..n]).unwrap(), ben);
        assert_eq!(t.core("owner").find_person(&typed).unwrap(), ben);
    }

    // A name that is somebody else's ID doesn't catch what is meant for
    // them.
    let short = cy.to_hex()[..6].to_string();
    t.name("ben", &format!("owner-{short}"));
    assert_eq!(find(&mut t, &format!("owner-{short}")).unwrap(), cy);
    t.name("ben", &short);
    assert!(find(&mut t, &short).is_err());
    assert_eq!(find(&mut t, &format!("member-{short}")).unwrap(), cy);
}
