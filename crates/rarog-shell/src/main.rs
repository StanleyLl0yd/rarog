mod remote;

use rarog_engine::{RenderOptions, render_html};
use rarog_types::Point;
use remote::LinkActivation;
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
        const USAGE: &str =
            "usage: rarog-shell --url URL [output.ppm] [--follow LINK_ID | --click X Y]";
        let url = args.next().ok_or(USAGE)?;
        let mut args = args.peekable();
        let output = if args
            .peek()
            .is_some_and(|arg| !matches!(arg.as_str(), "--follow" | "--click"))
        {
            args.next().ok_or(USAGE)?
        } else {
            "rarog.ppm".into()
        };
        let selection = match args.next().as_deref() {
            Some("--follow") => Some(LinkActivation::Named(
                args.next().filter(|id| !id.is_empty()).ok_or(USAGE)?,
            )),
            Some("--click") => {
                let mut coordinate = || {
                    args.next()
                        .and_then(|value| value.parse::<f32>().ok())
                        .filter(|value| value.is_finite() && *value >= 0.0)
                        .ok_or(USAGE)
                };
                Some(LinkActivation::Painted(Point {
                    x: coordinate()?,
                    y: coordinate()?,
                }))
            }
            None => None,
            _ => return Err(USAGE.into()),
        };
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        return remote::render_url(&url, &output, selection);
    }
    let output = args.next().unwrap_or_else(|| "rarog.ppm".into());
    let source = fs::read_to_string(&input)?;
    let rendered = render_html(&source, RenderOptions::default())?;
    fs::write(&output, rendered.framebuffer.to_ppm())?;
    println!("Rarog rendered {input} -> {output}");
    println!("display commands: {}", rendered.display_list.len());
    Ok(())
}
