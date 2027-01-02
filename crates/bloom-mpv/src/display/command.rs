//! The commands users configure to switch their display.

use std::process::Command;

pub(super) fn hdr_command(template: &str, enabled: bool) -> String {
    template.replace("{STATE}", if enabled { "on" } else { "off" })
}

pub(super) fn refresh_command(template: &str, hz: f64) -> String {
    let rate = format!("{hz:.3}");
    let rate = rate.trim_end_matches('0').trim_end_matches('.');
    template.replace("{RATE}", rate).replace("{RATE_INT}", &hz.round().to_string())
}

/// Splits at whitespace. Double quotes group, and three in a row stand for one quote character.
/// This is how Bloom has always read these settings; no shell is involved.
pub(super) fn split(command: &str) -> Vec<String> {
    let (mut words, mut word) = (Vec::new(), String::new());
    let (mut quotes, mut quoted) = (0, false);
    for char in command.chars() {
        if char == '"' {
            quotes += 1;
            if quotes == 3 { quotes = 0; word.push('"'); }
            continue;
        }
        if quotes == 1 { quoted = !quoted; }
        quotes = 0;
        if quoted || !char.is_whitespace() { word.push(char); }
        else if !word.is_empty() { words.push(std::mem::take(&mut word)); }
    }
    if !word.is_empty() { words.push(word); }
    words
}

pub(super) fn parse(command: &str) -> Option<Command> {
    let mut words = split(command).into_iter();
    let mut parsed = Command::new(words.next()?);
    parsed.args(words);
    Some(parsed)
}

/// Runs the commands one after the other in a process that outlives Bloom. A failed one does not
/// stop the next.
#[cfg(unix)]
pub(super) fn start_detached(commands: &[String]) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let script = shell_script(commands);
    if script.is_empty() { return Ok(()); }
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", &script]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    crate::child::ChildHandle::spawn(shell, crate::child::Placement::Plain, |_| {}).map(drop)
}

#[cfg(unix)]
fn shell_script(commands: &[String]) -> String {
    let quote = |word: &String| format!("'{}'", word.replace('\'', r#"'"'"'"#));
    let commands: Vec<String> = commands.iter().map(|command| split(command).iter().map(quote).collect::<Vec<_>>().join(" "))
        .filter(|command| !command.is_empty()).collect();
    commands.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders() {
        assert_eq!(hdr_command("hdr {STATE} {STATE}", true), "hdr on on");
        assert_eq!(hdr_command("hdr {STATE}", false), "hdr off");
        for (hz, expected) in [(23.976, "23.976/24"), (24.0, "24/24"), (59.94, "59.94/60"), (100.0, "100/100"), (23.976_023, "23.976/24")] {
            assert_eq!(refresh_command("{RATE}/{RATE_INT}", hz), expected);
        }
    }

    #[test]
    fn splits_like_qprocess() {
        assert_eq!(split(r#"  a "b c"  d"e f"g """quoted""" "" h"#), ["a", "b c", "de fg", "\"quoted\"", "h"]);
        assert_eq!(split(r#"/bin/sh -c "printf \\"x\\"""#), ["/bin/sh", "-c", r"printf \\x\\"]);
        assert!(split("  ").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn detached_commands_are_quoted_and_ordered() {
        let commands = [r#"one "it's $HOME""#.to_owned(), " ".to_owned(), "two;three".to_owned()];
        assert_eq!(shell_script(&commands), r#"'one' 'it'"'"'s $HOME'; 'two;three'"#);
    }
}
