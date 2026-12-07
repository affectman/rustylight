use std::{io, process::Command};

fn dispatch() -> io::Result<i32> {
    let executable = std::env::current_exe()?.with_file_name(if cfg!(windows) {
        "rustylight.exe"
    } else {
        "rustylight"
    });
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut client = Command::new(executable);
    if args.is_empty() {
        client.arg("--help");
    } else {
        client.args(args);
    }
    Ok(client.status()?.code().unwrap_or(1))
}

fn main() {
    match dispatch() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("Rustylight: {error}");
            std::process::exit(1);
        }
    }
}
