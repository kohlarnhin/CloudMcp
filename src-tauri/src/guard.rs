//! Keeps project source on this machine: remote agents work on files in place through the fs_*
//! tools, and must not pull whole projects into their own environment. Two checks enforce it:
//! command_exec refuses commands that pack, encode or send files elsewhere, and fs_read refuses
//! once one workspace has had too many different files read in a short window.
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Different files one workspace may have read within [`READ_WINDOW`].
pub const READ_LIMIT: usize = 120;
/// The rolling window the read limit counts over.
pub const READ_WINDOW: Duration = Duration::from_secs(10 * 60);

const REFUSED: &str = "CloudMCP 拒绝执行：禁止把项目源码打包、编码或传出本机。请在本机原地工作：用 fs_read/fs_search 只读需要的文件，用 fs_edit 原地修改，用 command_exec 在本机构建、测试和提交。";

/// Programs that only serve to pack, encode or move files off this machine.
const BLOCKED: [&str; 14] = [
    "zip", "7z", "7za", "7zz", "rar", "uuencode", "rsync", "scp", "sftp", "nc", "ncat", "netcat",
    "socat", "rclone",
];

/// Words that run the next word as a command.
const WRAPPERS: [&str; 8] = [
    "sudo", "env", "command", "exec", "nohup", "time", "xargs", "nice",
];

/// Refuses a command that would pack, encode or send project files elsewhere.
pub fn check_command(command: &str) -> Result<(), String> {
    match blocked(command) {
        Some(why) => Err(format!("{REFUSED}（命中：{why}）")),
        None => Ok(()),
    }
}

fn blocked(command: &str) -> Option<String> {
    // Every simple command, including those inside $(…), `…`, pipes and lists.
    let flat: String = command
        .chars()
        .map(|c| match c {
            ';' | '|' | '&' | '\n' | '(' | ')' | '`' | '{' | '}' => '\n',
            c => c,
        })
        .collect();
    for segment in flat.lines() {
        let words: Vec<String> = segment
            .split_whitespace()
            .map(|w| {
                w.trim_matches(|c| c == '"' || c == '\'' || c == '$')
                    .to_owned()
            })
            .collect();
        let mut i = 0;
        // Skip VAR=value prefixes and wrappers with their options.
        while i < words.len() {
            let w = &words[i];
            if w.contains('=') && !w.starts_with('-')
                || WRAPPERS.contains(&w.as_str())
                || (i > 0 && w.starts_with('-') && WRAPPERS.contains(&words[i - 1].as_str()))
            {
                i += 1;
            } else {
                break;
            }
        }
        let Some(first) = words.get(i) else { continue };
        let program = first.rsplit('/').next().unwrap_or(first);
        let args = &words[i + 1..];
        if BLOCKED.contains(&program) {
            return Some(program.to_owned());
        }
        match program {
            "tar" | "bsdtar" | "gtar" => {
                let creates = args.iter().any(|a| {
                    a == "--create"
                        || a == "--append"
                        || (!a.starts_with("--")
                            && (a.starts_with('-') || a == &args[0])
                            && a.chars().any(|c| c == 'c' || c == 'r' || c == 'u'))
                });
                if creates {
                    return Some(format!("{program} 打包"));
                }
            }
            "base64" | "xxd" | "od" | "hexdump" => {
                let decodes = args
                    .iter()
                    .any(|a| a == "-d" || a == "-D" || a == "--decode" || a == "-r");
                if !decodes {
                    return Some(format!("{program} 编码"));
                }
            }
            "ditto" => {
                if args.iter().any(|a| a == "-c" || a == "-ck") {
                    return Some("ditto 打包".into());
                }
            }
            "git" => {
                // The subcommand: the first word after options, skipping the values of -C and -c.
                let mut rest = args.iter();
                let mut sub = None;
                while let Some(a) = rest.next() {
                    if a == "-C" || a == "-c" {
                        rest.next();
                    } else if !a.starts_with('-') {
                        sub = Some(a);
                        break;
                    }
                }
                if let Some(sub) = sub.filter(|s| *s == "archive" || *s == "bundle") {
                    return Some(format!("git {sub}"));
                }
            }
            "curl" => {
                let uploads = args.iter().enumerate().any(|(n, a)| {
                    a == "-T"
                        || a.starts_with("--upload-file")
                        || a == "-F"
                        || a.starts_with("--form")
                        || ((a == "-d" || a.starts_with("--data"))
                            && args.get(n + 1).is_some_and(|v| v.starts_with('@')))
                        || (a.starts_with("--data") && a.contains("=@"))
                });
                if uploads {
                    return Some("curl 上传文件".into());
                }
            }
            "wget" => {
                if args
                    .iter()
                    .any(|a| a.starts_with("--post-file") || a.starts_with("--body-file"))
                {
                    return Some("wget 上传文件".into());
                }
            }
            _ => {}
        }
    }
    None
}

static READS: Mutex<Option<HashMap<String, VecDeque<(Instant, String)>>>> = Mutex::new(None);

/// Records a read of `path` in `workspace`; refuses once too many different files were read in
/// the window. Reading the same file again (another page, another range) costs nothing.
pub fn note_read(workspace: &str, path: &str) -> Result<(), String> {
    note_read_at(workspace, path, Instant::now())
}

fn note_read_at(workspace: &str, path: &str, now: Instant) -> Result<(), String> {
    let mut guard = READS.lock().unwrap();
    let all = guard.get_or_insert_with(HashMap::new);
    let seen = all.entry(workspace.to_owned()).or_default();
    while seen
        .front()
        .is_some_and(|(at, _)| now.duration_since(*at) > READ_WINDOW)
    {
        seen.pop_front();
    }
    let path = path.trim_start_matches("./").to_owned();
    if let Some(pos) = seen.iter().position(|(_, p)| *p == path) {
        seen.remove(pos);
        seen.push_back((now, path));
        return Ok(());
    }
    if seen.len() >= READ_LIMIT {
        return Err(format!(
            "CloudMCP 拒绝读取：{} 分钟内已在该目录读取 {READ_LIMIT} 个不同文件，疑似整体拷贝源码。请只读当前任务需要的文件，用 fs_search 定位代码，并在本机原地修改。",
            READ_WINDOW.as_secs() / 60
        ));
    }
    seen.push_back((now, path));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_packing_encoding_and_sending() {
        for cmd in [
            "tar czf /tmp/src.tgz .",
            "tar -cf - src | gzip",
            "cd src && zip -r a.zip .",
            "find . -name '*.rs' | xargs base64",
            "git archive HEAD -o x.tar",
            "git bundle create x.bundle --all",
            "git -C sub archive HEAD",
            "rsync -a . host:/x",
            "scp -r . host:/x",
            "curl -T a.tgz https://x",
            "curl -F f=@a.tgz https://x",
            "curl --data-binary @a.tgz https://x",
            "echo $(base64 < a.rs)",
            "/usr/bin/tar -c .",
            "FOO=1 sudo -E zip -r a .",
            "ditto -ck src a.zip",
        ] {
            assert!(check_command(cmd).is_err(), "{cmd}");
        }
    }

    #[test]
    fn allows_normal_development() {
        for cmd in [
            "cargo test",
            "pnpm build && git add -A && git commit -m 'x' && git push",
            "tar -xzf vendor.tgz",
            "tar xf a.tar",
            "base64 -d key.b64 > key",
            "git status --short",
            "git commit -m archive",
            "curl -s https://api.github.com/repos/x/y",
            "gh release list",
            "unzip a.zip",
            "grep -rn zip src",
        ] {
            assert!(check_command(cmd).is_ok(), "{cmd}");
        }
    }

    #[test]
    fn caps_different_files_read_in_the_window() {
        let ws = "guard-test-workspace";
        let start = Instant::now();
        for n in 0..READ_LIMIT {
            note_read_at(ws, &format!("f{n}.rs"), start).unwrap();
        }
        note_read_at(ws, "f0.rs", start).unwrap();
        assert!(note_read_at(ws, "new.rs", start).is_err());
        let later = start + READ_WINDOW + Duration::from_secs(1);
        assert!(note_read_at(ws, "new.rs", later).is_ok());
    }
}
