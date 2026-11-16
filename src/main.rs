use std::path::Path;

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    let verbose = args.last().is_some_and(|arg| arg == "--verbose");
    if verbose {
        args.pop();
    }
    let jobs = if args.len() >= 7 && args[args.len() - 2] == "--jobs" {
        let value = args.pop().expect("jobs value");
        args.pop();
        match value.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => {
                eprintln!("--jobs must be a positive integer");
                std::process::exit(2);
            }
        }
    } else {
        1
    };
    let count = match args.as_slice() {
        [_, command, _, _, flag] if command == "fetch" && flag == "--all" => None,
        [_, command, _, _, flag, n] if command == "fetch" && flag == "--max-files" => {
            match n.parse::<usize>() {
                Ok(n) if n > 0 => Some(n),
                _ => {
                    eprintln!("--max-files must be a positive integer");
                    std::process::exit(2);
                }
            }
        }
        _ => {
            eprintln!(
                "Usage: sapayoa fetch <doi> <output-directory> (--all | --max-files N) [--jobs N] [--verbose]"
            );
            std::process::exit(2);
        }
    };
    if let Err(error) = sapayoa::fetch(&args[2], Path::new(&args[3]), count, jobs, verbose) {
        eprintln!("sapayoa: {error}");
        std::process::exit(1);
    }
}
