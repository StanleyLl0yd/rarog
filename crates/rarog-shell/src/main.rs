mod remote;

use rarog_engine::{RenderOptions, render_html};
use rarog_types::Point;
use remote::PageAction;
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
        const USAGE: &str = "usage: rarog-shell --url URL [output.ppm] [--follow LINK_ID | --click X Y | --submit FIELD_ID TEXT X Y | --edit TEXT X Y [KEY ...] | --enter TEXT X Y [KEY ...]]\nKEY is ArrowLeft, ArrowRight or Backspace";
        let url = args.next().ok_or(USAGE)?;
        let mut args = args.peekable();
        let output = if args.peek().is_some_and(|arg| {
            !matches!(
                arg.as_str(),
                "--follow" | "--click" | "--submit" | "--edit" | "--enter"
            )
        }) {
            args.next().ok_or(USAGE)?
        } else {
            "rarog.ppm".into()
        };
        let selection = match args.next().as_deref() {
            Some("--follow") => Some(PageAction::FollowLink(
                args.next().filter(|id| !id.is_empty()).ok_or(USAGE)?,
            )),
            Some("--click") => Some(PageAction::ClickLink(
                viewport_point(&mut args).ok_or(USAGE)?,
            )),
            Some("--submit") => Some(PageAction::SubmitGetForm {
                field_id: args.next().filter(|id| !id.is_empty()).ok_or(USAGE)?,
                text: args.next().ok_or(USAGE)?,
                point: viewport_point(&mut args).ok_or(USAGE)?,
            }),
            Some(action @ ("--edit" | "--enter")) => Some(PageAction::EditText {
                text: args.next().ok_or(USAGE)?,
                point: viewport_point(&mut args).ok_or(USAGE)?,
                keys: args
                    .by_ref()
                    .map(|key| {
                        matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Backspace")
                            .then_some(key)
                    })
                    .collect::<Option<Vec<_>>>()
                    .ok_or(USAGE)?,
                submit: action == "--enter",
            }),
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

fn viewport_point(args: &mut impl Iterator<Item = String>) -> Option<Point> {
    let mut coordinate = || {
        args.next()?
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
    };
    Some(Point {
        x: coordinate()?,
        y: coordinate()?,
    })
}
