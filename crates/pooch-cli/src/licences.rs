//! `pooch licences`: Pooch's own licence and where its source code is, then
//! the notices of everything by others that is part of it. The desktop app
//! shows the same files. How they are made: docs/licences.md.

use std::io::{self, Write};
use std::process::ExitCode;

const LICENCE: &str = include_str!("../../../LICENSE");
const TERMS: &str = include_str!("../../../LICENSE-ADDITIONAL-TERMS.md");
const OTHERS: &str = include_str!("../../../THIRD-PARTY-NOTICES.txt");

/// Prints them all. Needs no community, no data folder and no network.
pub fn print() -> ExitCode {
    match write(&mut io::stdout().lock()) {
        // `pooch licences | head` has seen enough.
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            eprintln!("Pooch couldn't print the licences: {e}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

fn write(out: &mut impl Write) -> io::Result<()> {
    writeln!(
        out,
        "Pooch {}\n\
         Copyright (C) 2026 John Sideserf and contributors\n\n\
         You may use, change and share Pooch under the GNU Affero General Public\n\
         License, version 3 only, with two additional terms. It comes without any\n\
         warranty. The licence and the terms follow, and then the notices of the\n\
         many other people whose work is part of Pooch.\n\n\
         The source code is at {}",
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_REPOSITORY"),
    )?;
    let line = "-".repeat(72);
    for text in [LICENCE, TERMS, OTHERS] {
        write!(out, "\n{line}\n\n{}\n", text.trim_end())?;
    }
    out.flush()
}
