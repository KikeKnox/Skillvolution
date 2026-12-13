//! Whether a shell command an agent ran writes files: an edit made through the shell
//! (`sed -i`, a redirection, `git apply`) is work a review must cover, like one made
//! with the client's edit tool. A heuristic over the command text: it catches the
//! common ways agents edit through a shell, not a script that opens files itself
//! (`python3 fix.py`), and it never runs or parses the command for real.
//!
//! The OpenCode plugin (`assets/opencode/skillvolution.js`) keeps a copy of these
//! lists and of the logic (a test in `clients/mod.rs` checks the lists and runs it with node).

/// Commands that write, move or delete files whatever their arguments.
pub const WRITING_COMMANDS: &[&str] = &[
    "rm", "mv", "cp", "touch", "mkdir", "rmdir", "tee", "patch", "truncate", "ln", "dd", "install",
    "unzip", "rsync",
];
/// `git` subcommands that change the working tree, the index or the history.
pub const WRITING_GIT: &[&str] = &[
    "apply",
    "am",
    "commit",
    "checkout",
    "switch",
    "restore",
    "reset",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
    "stash",
    "pull",
    "rm",
    "mv",
];
/// PowerShell cmdlets that write files (matched case-insensitively).
pub const WRITING_CMDLETS: &[&str] = &[
    "set-content",
    "add-content",
    "out-file",
    "new-item",
    "remove-item",
    "move-item",
    "copy-item",
    "rename-item",
];
/// Words skipped before the command itself: prefixes that run the next word.
const PREFIXES: &[&str] = &["sudo", "env", "command", "exec", "time", "nohup", "xargs"];

/// Whether `command` (one shell command line, possibly several commands joined by
/// `&&`, `;`, `|` or newlines) looks like it writes files.
pub fn writes_files(command: &str) -> bool {
    redirects_to_file(command) || segments(command).any(|words| segment_writes(&words))
}

/// A `>` or `>>` outside quotes whose target is not a `/dev/` device or another file
/// descriptor (`2>&1`). `->`, `=>` and `>=` are not redirections.
fn redirects_to_file(command: &str) -> bool {
    let chars: Vec<char> = command.chars().collect();
    let (mut single, mut double) = (false, false);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' if !single => i += 1,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '>' if !single && !double => {
                let before = i.checked_sub(1).map(|j| chars[j]);
                let mut j = i + 1;
                if chars.get(j) == Some(&'>') {
                    j += 1;
                }
                let next = chars.get(j).copied();
                let arrow = matches!(before, Some('-' | '=')) || next == Some('=');
                if !arrow && next != Some('&') && next != Some('(') {
                    let target: String = chars[j..]
                        .iter()
                        .skip_while(|c| c.is_whitespace())
                        .take_while(|c| !c.is_whitespace())
                        .collect();
                    if !target.is_empty() && !target.starts_with("/dev/") {
                        return true;
                    }
                }
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// The words of each simple command: split on newlines, `;`, `&` and `|` (so `&&` and
/// `||` too) and on `(`/`)` and backticks, ignoring quotes (a separator inside quotes
/// only makes a spurious segment, which rarely starts with a writing command).
fn segments(command: &str) -> impl Iterator<Item = Vec<&str>> {
    command
        .split(['\n', ';', '&', '|', '(', ')', '`'])
        .map(|segment| segment.split_whitespace().collect::<Vec<_>>())
        .filter(|words| !words.is_empty())
}

fn segment_writes(words: &[&str]) -> bool {
    let mut rest = words;
    // Skip `VAR=value` assignments and runner prefixes with their flags.
    while let Some((first, tail)) = rest.split_first() {
        let assignment = first.contains('=') && !first.starts_with('-');
        if assignment
            || PREFIXES.contains(first)
            || (first.starts_with('-') && rest.len() < words.len())
        {
            rest = tail;
        } else {
            break;
        }
    }
    let Some((first, args)) = rest.split_first() else {
        return false;
    };
    let name = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let lower = name.to_ascii_lowercase();
    if WRITING_COMMANDS.contains(&name) || WRITING_CMDLETS.contains(&lower.as_str()) {
        return true;
    }
    match name {
        // `-i`, `-i.bak`, `-Ei`, `--in-place`: an in-place edit.
        "sed" | "perl" => args.iter().any(|arg| {
            *arg == "--in-place"
                || arg.starts_with("--in-place=")
                || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('i'))
        }),
        "git" => {
            // The first word that is neither an option nor the value of `-C`/`-c`.
            let mut args = args.iter();
            while let Some(arg) = args.next() {
                if matches!(
                    *arg,
                    "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
                ) {
                    args.next();
                } else if !arg.starts_with('-') {
                    return WRITING_GIT.contains(arg);
                }
            }
            false
        }
        "find" => args
            .iter()
            .any(|arg| *arg == "-delete" || *arg == "-exec" || *arg == "-execdir"),
        _ => false,
    }
}

/// Commands that write files, for the tests here and the OpenCode plugin's.
#[cfg(test)]
pub(crate) const WRITING_EXAMPLES: &[&str] = &[
    "sed -i 's/a/b/' listing.py && python3 -m unittest -v",
    "sed -Ei.bak 's/a/b/' f",
    "perl -pi -e 's/a/b/' f",
    "cat > fix.py <<'EOF'\nprint(1)\nEOF",
    "echo hi >> notes.txt",
    "python3 gen.py >out.json 2>/dev/null",
    "cd src; git apply ../fix.patch",
    "git -C repo commit -am 'fix'",
    "sudo rm -rf build",
    "FOO=1 mv a b",
    "/usr/bin/cp a b",
    "find . -name '*.pyc' -delete",
    "ls | xargs -0 rm",
    "Set-Content -Path a.txt -Value x",
    "printf x | tee out.txt",
    "(cd x && touch y)",
];

/// Commands that only read, for the tests here and the OpenCode plugin's.
#[cfg(test)]
pub(crate) const READING_EXAMPLES: &[&str] = &[
    "python3 -m unittest -v 2>&1 | tail -40",
    "git status --short && git diff",
    "git log --oneline -5",
    "cat listing.py test_listing.py",
    "grep -rn 'a > b' src",
    "python3 -c \"print(1 > 0)\"",
    "ls -la >/dev/null 2>&1",
    "cargo test 2>&1 >&2",
    "sed -n '1,20p' file",
    "perl -ne 'print if /x/' f",
    "[ \"$a\" -ge 1 ] && echo ok",
    "awk '$1 >= 2' f",
    "rg 'x => y' .",
];

#[cfg(test)]
mod tests {
    use super::{READING_EXAMPLES, WRITING_EXAMPLES, writes_files};

    #[test]
    fn edits_through_the_shell_are_writes() {
        for command in WRITING_EXAMPLES {
            assert!(writes_files(command), "{command}");
        }
    }

    #[test]
    fn reading_commands_are_not_writes() {
        for command in READING_EXAMPLES {
            assert!(!writes_files(command), "{command}");
        }
    }
}
