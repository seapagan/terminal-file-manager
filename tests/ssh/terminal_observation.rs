use crate::interoperability::terminal_driver::screen::Screen;

pub(super) fn rendered_contains(output: &str, marker: &str) -> bool {
    if output.contains(marker) {
        return true;
    }
    let marker: Vec<_> = marker
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let mut screen = Screen::default();
    // Check preceding cells before a later control sequence can erase them.
    output
        .as_bytes()
        .split_inclusive(|&byte| matches!(byte, b'\x1b' | b'\r'))
        .any(|span| {
            screen.observe(span).expect("replay SSH terminal output");
            screen.contains_fresh(&marker)
        })
}

#[test]
fn observes_the_password_prompt_when_positioned_writes_reuse_cells() {
    let prompt = "SSH password authentication";
    let fragmented = "\x1b[6;22Hp\x1b[6;18HSSH \x1b[1Cassword\x1b[1Cauthentication";
    assert!(!fragmented.contains(prompt));
    assert!(rendered_contains(fragmented, prompt));
    assert!(!rendered_contains(
        &fragmented.replace("assword", "asswordless"),
        prompt,
    ));
}

#[test]
fn observes_a_prompt_that_is_erased_later_in_the_same_transcript() {
    let fragmented = "\x1b[6;18HVerify\x1b[1C SSH\x1b[1Chost\x1b[6;18H\x1b[30X";
    assert!(rendered_contains(fragmented, "Verify SSH host"));
    assert!(!rendered_contains(fragmented, "Verify SFTP host"));
}
