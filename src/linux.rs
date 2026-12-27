//! What win.rs does, on Linux.

/// The terminal window's name.
pub fn title(text: &str) {
    println!("\x1b]0;{text}\x07");
}

/// Closing the terminal ends everything started in it, so there is nothing to do.
// shortcut: a video goes on when only this program is killed; prctl(PR_SET_PDEATHSIG) would end it
pub fn end_with_this_program(_: &std::process::Child) {}
