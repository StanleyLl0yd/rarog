mod remote;

use rarog_engine::{RenderOptions, render_html};
use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rarog-shell: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let input = args.next().unwrap_or_else(|| "examples/hello.html".into());
    if input == "--url" {
        const USAGE: &str = "usage: rarog-shell --url URL [output.ppm] [--follow LINK_ID]";
        let url = args.next().ok_or(USAGE)?;
        let mut args = args.peekable();
        let output = if args.peek().is_some_and(|arg| arg != "--follow") {
            args.next().ok_or(USAGE)?
        } else {
            "rarog.ppm".into()
        };
        let follow = match args.next().as_deref() {
            Some("--follow") => Some(args.next().filter(|id| !id.is_empty()).ok_or(USAGE)?),
            None => None,
            _ => return Err(USAGE.into()),
        };
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        return remote::render_url(&url, &output, follow.as_deref());
    }
    let output = args.next().unwrap_or_else(|| "rarog.ppm".into());
    let source = fs::read_to_string(&input)?;
    let rendered = render_html(&source, RenderOptions::default())?;
    fs::write(&output, rendered.framebuffer.to_ppm())?;
    println!("Rarog rendered {input} -> {output}");
    println!("display commands: {}", rendered.display_list.len());
    Ok(())
}
