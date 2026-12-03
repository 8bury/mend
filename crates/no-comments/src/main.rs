use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut fix = false;
    let mut root = None;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--fix" => fix = true,
            "-h" | "--help" => {
                println!(
                    "usage: no-comments [--fix] [DIR]\nLists comments in .rs, .toml, .yml and .weir files under DIR (default: .); --fix removes them."
                );
                return ExitCode::SUCCESS;
            }
            _ => root = Some(PathBuf::from(arg)),
        }
    }
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    if fix {
        return match no_comments::fix(&root) {
            Ok(n) => {
                println!("removed comments from {n} file(s)");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("no-comments: {e}");
                ExitCode::from(2)
            }
        };
    }
    match no_comments::scan(&root) {
        Ok(comments) if comments.is_empty() => ExitCode::SUCCESS,
        Ok(comments) => {
            for c in &comments {
                println!("{}:{}:{}: {}", c.path.display(), c.line, c.column, c.text);
            }
            eprintln!("{} comment(s) found; `--fix` removes them", comments.len());
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("no-comments: {e}");
            ExitCode::from(2)
        }
    }
}
