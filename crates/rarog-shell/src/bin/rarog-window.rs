#[cfg(target_os = "windows")]
#[path = "rarog-window/input.rs"]
mod input;

#[cfg(any(target_os = "windows", test))]
enum WindowSource {
    File(String),
    Network { url: String, deferred_script: bool },
}

#[cfg(any(target_os = "windows", test))]
impl WindowSource {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, &'static str> {
        const USAGE: &str = "usage: rarog-window [FILE | --url URL [--deferred-script]]";
        let input = args.next().unwrap_or_else(|| "examples/hello.html".into());
        if input == "--url" {
            let url = args
                .next()
                .filter(|url| !url.starts_with("--"))
                .ok_or(USAGE)?;
            let deferred_script = match args.next().as_deref() {
                None => false,
                Some("--deferred-script") if args.next().is_none() => true,
                Some(_) => return Err(USAGE),
            };
            Ok(Self::Network {
                url,
                deferred_script,
            })
        } else if input == "--deferred-script" || args.next().is_some() {
            Err(USAGE)
        } else {
            Ok(Self::File(input))
        }
    }
}

#[cfg(any(target_os = "windows", test))]
fn window_caption(source: &str, title: Option<&str>) -> String {
    let title: String = title.unwrap_or_default().chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(256)
        .collect();
    if title.is_empty() {
        format!("Rarog GPU — {source}")
    } else {
        format!("Rarog GPU — {source} — {title}")
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::WindowSource;
    use super::input::WindowInput;
    use pollster::block_on;
    use rarog_compositor::{
        FrameCause, FrameDecision, FrameId, FramePlanner, FrameSubmission, OwnedFrameSubmission,
        PresentationStatus, PresentingCompositorWorker, SurfaceId, SurfaceSize,
    };
    use rarog_engine::{
        BaseUrl, Engine, NavigationRequest, NavigationStartOutcome, RenderOptions, View,
        ViewOptions,
    };
    use rarog_platform::PlatformInputEvent;
    use rarog_platform_windows::{
        WindowsGpuError, WindowsPlatformHost, WindowsPresentingCompositor,
    };
    use rarog_shell::remote::{DocumentLoad, NetworkJob, NetworkReply, start_network_worker};
    use rarog_types::{Point, Size};
    use std::error::Error;
    use std::fs;
    use std::io;
    use std::sync::Arc;
    use std::sync::mpsc::SyncSender;
    use winit::application::ApplicationHandler;
    use winit::dpi::LogicalSize;
    use winit::event::{MouseScrollDelta, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Icon, Window, WindowId};

    pub fn run() -> Result<(), Box<dyn Error>> {
        let source = WindowSource::parse(std::env::args().skip(1))?;
        #[cfg(feature = "spidermonkey-qualification")]
        let js;
        let document_load = match &source {
            WindowSource::Network {
                deferred_script: true,
                ..
            } => {
                #[cfg(feature = "spidermonkey-qualification")]
                {
                    js = rarog_script_spidermonkey::SpiderMonkeyEngine::initialize()?;
                }
                DocumentLoad::with_deferred_script(
                    #[cfg(feature = "spidermonkey-qualification")]
                    &js,
                )?
            }
            _ => DocumentLoad::default(),
        };
        let platform = Arc::new(WindowsPlatformHost::try_new()?);
        let engine = Engine::builder()
            .platform_host_arc(platform.clone())
            .build()?;
        let mut view = engine.create_view(ViewOptions::default())?;
        let event_loop = EventLoop::<WindowEventMessage>::with_user_event().build()?;
        let (input, network, loading) = match source {
            WindowSource::Network { url, .. } => {
                let NavigationStartOutcome::Started(start) =
                    view.begin_navigation(NavigationRequest::new(url.as_str()))?
                else {
                    return Err("navigation was blocked".into());
                };
                let proxy = event_loop.create_proxy();
                let network = start_network_worker(move |reply| proxy.send_event(reply).is_ok())?;
                network.try_send(NetworkJob::Document(start.into_parts().0))?;
                (url, Some(network), true)
            }
            WindowSource::File(input) => {
                view.load_html(fs::read_to_string(&input)?, BaseUrl::about_blank())?;
                (input, None, false)
            }
        };

        let surface_id = SurfaceId::new(1).expect("non-zero bootstrap surface id");
        let mut app = WindowApp {
            input,
            view,
            platform,
            window: None,
            compositor: None,
            planner: FramePlanner::new(surface_id),
            input_events: WindowInput::default(),
            network,
            document_load,
            loading,
            presented: false,
            fatal_error: None,
        };
        event_loop.run_app(&mut app)?;
        app.fatal_error
            .map_or(Ok(()), |error| Err(io::Error::other(error).into()))
    }

    type WindowEventMessage = Result<NetworkReply, String>;

    struct WindowApp<'engine> {
        input: String,
        document_load: DocumentLoad<'engine>,
        view: View,
        platform: Arc<WindowsPlatformHost>,
        window: Option<Arc<Window>>,
        compositor: Option<PresentingCompositorWorker<WindowsGpuError>>,
        planner: FramePlanner,
        input_events: WindowInput,
        network: Option<SyncSender<NetworkJob>>,
        loading: bool,
        presented: bool,
        fatal_error: Option<String>,
    }

    impl WindowApp<'_> {
        fn initialize(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
            if let Some(window) = &self.window {
                window.request_redraw();
                return Ok(());
            }

            let icon = Icon::from_rgba(
                include_bytes!("../../../../assets/branding/rarog-window-icon-24.rgba").to_vec(),
                24,
                24,
            )?;
            let attributes = Window::default_attributes()
                .with_title(self.title())
                .with_window_icon(Some(icon))
                .with_inner_size(LogicalSize::new(1024.0, 768.0));
            let window = Arc::new(event_loop.create_window(attributes)?);
            window.set_ime_allowed(self.network.is_some());
            let window_handle = window.window_handle()?;
            let hwnd = match window_handle.as_raw() {
                RawWindowHandle::Win32(handle) => handle.hwnd,
                _ => return Err(io::Error::other("winit did not expose a Win32 HWND").into()),
            };
            self.platform.attach_accessibility_window(hwnd)?;
            let size = window.inner_size();
            let backend = block_on(WindowsPresentingCompositor::request(
                Arc::clone(&window),
                size.width,
                size.height,
            ))?;
            let compositor = PresentingCompositorWorker::spawn(backend)?;

            self.window = Some(Arc::clone(&window));
            self.compositor = Some(compositor);
            window.request_redraw();
            Ok(())
        }

        fn resize(&mut self) {
            self.presented = false;
            self.view.cancel_pointer_activation();
            self.view.request_frame(FrameCause::Resize);
        }

        fn title(&self) -> String {
            if self.loading {
                "Rarog GPU — Loading".into()
            } else {
                let origin = self.view.document_url().and_then(|url| {
                    let host = url.host()?;
                    let port = url
                        .port()
                        .map(|port| format!(":{port}"))
                        .unwrap_or_default();
                    Some(format!("{}://{host}{port}", url.scheme()))
                });
                super::window_caption(
                    origin.as_deref().unwrap_or(&self.input),
                    self.view.document_title().as_deref(),
                )
            }
        }

        fn finish_network_reply(&mut self, reply: NetworkReply) -> Result<(), Box<dyn Error>> {
            if !self.loading {
                return Ok(());
            }
            let viewport = self
                .window
                .as_ref()
                .map(|window| window.inner_size())
                .filter(|size| size.width > 0 && size.height > 0)
                .map_or(RenderOptions::default().viewport, |size| Size {
                    width: size.width as f32,
                    height: size.height as f32,
                });
            match self.document_load.complete(&mut self.view, reply, viewport) {
                Ok(Some(job)) => {
                    self.network
                        .as_ref()
                        .ok_or("network worker is unavailable")?
                        .try_send(job)?;
                    return Ok(());
                }
                Ok(None) => {}
                Err(error) if self.view.document_url().is_some() => {
                    eprintln!("rarog-window: {error}");
                }
                Err(error) => return Err(error),
            }
            self.loading = false;
            self.presented = false;
            self.view.request_frame(FrameCause::SceneChange);
            if let Some(window) = &self.window {
                window.set_title(&self.title());
                window.request_redraw();
            }
            Ok(())
        }

        fn handle_input(&mut self, event: PlatformInputEvent) -> Result<(), Box<dyn Error>> {
            if self.loading {
                return Ok(());
            }
            #[cfg(feature = "spidermonkey-qualification")]
            if self.document_load.needs_input_frame(&self.view, &event) {
                self.render()?;
            }
            let Some(network) = &self.network else {
                return Ok(());
            };
            if matches!(&event, PlatformInputEvent::Pointer(_)) && !self.presented {
                self.view.cancel_pointer_activation();
                return Ok(());
            }
            let outcome = match self.document_load.handle_input(&mut self.view, &event) {
                Err(error)
                    if error.kind() == rarog_engine::NavigationErrorKind::DocumentScriptFailed =>
                {
                    eprintln!("rarog-window: {error}");
                    None
                }
                result => result?,
            };
            if let Some(NavigationStartOutcome::Started(start)) = outcome {
                network.try_send(NetworkJob::Document(start.into_parts().0))?;
                self.loading = true;
                if let Some(window) = &self.window {
                    window.set_title(&self.title());
                }
            } else if !self.view.pending_frame_reasons().is_empty() {
                if let Some(window) = &self.window {
                    window.set_title(&self.title());
                    window.request_redraw();
                }
            }
            Ok(())
        }

        fn present_retained(&mut self) -> Result<PresentationStatus, Box<dyn Error>> {
            let Some(compositor) = self.compositor.as_ref() else {
                return Ok(PresentationStatus::Deferred);
            };
            compositor.try_present_retained()?;
            let completion = compositor.recv_completion()?;
            if completion.frame().is_some() {
                return Err(
                    io::Error::other("retained presentation returned a frame completion").into(),
                );
            }
            let status = completion.result()?;
            self.request_redraw_if_deferred(status);
            Ok(status)
        }

        fn submit_and_present(
            &mut self,
            submission: OwnedFrameSubmission,
        ) -> Result<PresentationStatus, Box<dyn Error>> {
            let expected = submission.frame_id();
            let Some(compositor) = self.compositor.as_ref() else {
                return Ok(PresentationStatus::Deferred);
            };
            compositor.try_submit_and_present(submission)?;
            let completion = compositor.recv_completion()?;
            if completion.frame() != Some(expected) {
                return Err(completion_mismatch(expected, completion.frame()).into());
            }
            let status = completion.result()?;
            self.request_redraw_if_deferred(status);
            Ok(status)
        }

        fn request_redraw_if_deferred(&self, status: PresentationStatus) {
            if status == PresentationStatus::Deferred {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
        }

        fn render(&mut self) -> Result<(), Box<dyn Error>> {
            if self.loading {
                return Ok(());
            }
            let Some(window) = self.window.as_ref() else {
                return Ok(());
            };
            let size = window.inner_size();
            if size.width == 0 || size.height == 0 {
                return Ok(());
            }

            let Some(request) = self.view.begin_frame_request()? else {
                self.presented = self.present_retained()? == PresentationStatus::Presented;
                return Ok(());
            };
            let request_id = request.id();
            let outcome = self.render_scheduled(size.width, size.height, request.primary_cause());

            match outcome {
                Ok(PresentationStatus::Presented) => {
                    if !self.presented && self.network.is_none() {
                        if let Some(window) = &self.window {
                            window.set_title(&self.title());
                        }
                    }
                    self.presented = true;
                    self.view.complete_frame_request(request_id)?;
                    Ok(())
                }
                Ok(PresentationStatus::Deferred) => {
                    self.presented = false;
                    self.view.cancel_pointer_activation();
                    self.view.discard_frame_request(request_id)?;
                    // This render already consumed its damage. Retry the full frame.
                    self.view.request_frame(FrameCause::Initial);
                    Ok(())
                }
                Err(error) => {
                    self.view.discard_frame_request(request_id)?;
                    Err(error)
                }
            }
        }

        fn render_scheduled(
            &mut self,
            width: u32,
            height: u32,
            cause: FrameCause,
        ) -> Result<PresentationStatus, Box<dyn Error>> {
            let surface_size = SurfaceSize::new(width, height);
            let frame = self.view.render(Size {
                width: width as f32,
                height: height as f32,
            })?;
            let decision =
                frame.plan_compositor_frame_with_cause(&mut self.planner, surface_size, cause)?;

            match decision {
                FrameDecision::Noop => self.present_retained(),
                FrameDecision::Suspended { .. } => Ok(PresentationStatus::Deferred),
                FrameDecision::Submit(plan) => {
                    let id = plan.id();
                    let submission = OwnedFrameSubmission::from_borrowed(FrameSubmission {
                        plan: &plan,
                        display_list: frame.display_list,
                        image_resources: Some(frame.image_resources),
                        viewport_translation: frame.viewport_translation,
                        clear_color: frame.clear_color,
                    });
                    let outcome = self.submit_and_present(submission);

                    match outcome {
                        Ok(PresentationStatus::Presented) => {
                            self.planner.complete(id)?;
                            Ok(PresentationStatus::Presented)
                        }
                        Ok(PresentationStatus::Deferred) => {
                            self.planner.discard(id)?;
                            Ok(PresentationStatus::Deferred)
                        }
                        Err(error) => {
                            self.planner.discard(id)?;
                            Err(error)
                        }
                    }
                }
            }
        }

        fn scroll(&mut self, delta: MouseScrollDelta) -> Result<(), Box<dyn Error>> {
            if self.loading || self.view.root_scroll_node().is_none() {
                return Ok(());
            }

            let delta = match delta {
                MouseScrollDelta::LineDelta(x, y) => Point {
                    x: -x * 40.0,
                    y: -y * 40.0,
                },
                MouseScrollDelta::PixelDelta(position) => Point {
                    x: -(position.x as f32),
                    y: -(position.y as f32),
                },
            };
            let changed = self.view.scroll_root_by(delta)?;
            if changed.changed() {
                self.presented = false;
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            Ok(())
        }

        fn fail(&mut self, event_loop: &ActiveEventLoop, error: &dyn std::fmt::Display) {
            self.fatal_error = Some(error.to_string());
            event_loop.exit();
        }
    }

    fn completion_mismatch(expected: FrameId, actual: Option<FrameId>) -> io::Error {
        io::Error::other(format!(
            "compositor completion mismatch: expected {expected:?}, got {actual:?}"
        ))
    }

    impl ApplicationHandler<WindowEventMessage> for WindowApp<'_> {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if let Err(error) = self.initialize(event_loop) {
                self.fail(event_loop, error.as_ref());
            }
        }

        fn user_event(&mut self, event_loop: &ActiveEventLoop, event: WindowEventMessage) {
            let result = match event {
                Ok(reply) => self.finish_network_reply(reply),
                Err(error) => Err(error.into()),
            };
            if let Err(error) = result {
                self.fail(event_loop, error.as_ref());
            }
        }

        fn window_event(
            &mut self,
            event_loop: &ActiveEventLoop,
            window_id: WindowId,
            event: WindowEvent,
        ) {
            if self.window.as_ref().map(|window| window.id()) != Some(window_id) {
                return;
            }

            for input in self.input_events.translate(&event).into_iter().flatten() {
                if let Err(error) = self.handle_input(input) {
                    self.fail(event_loop, error.as_ref());
                    return;
                }
            }
            match event {
                WindowEvent::Focused(false) => self.view.cancel_keyboard_activation(),
                WindowEvent::CloseRequested => event_loop.exit(),
                WindowEvent::Resized(_) => {
                    self.resize();
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    if let Err(error) = self.scroll(delta) {
                        self.fail(event_loop, error.as_ref());
                    }
                }
                WindowEvent::RedrawRequested => {
                    if let Err(error) = self.render() {
                        self.fail(event_loop, error.as_ref());
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn main() -> std::process::ExitCode {
    match windows::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rarog-window: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn main() -> std::process::ExitCode {
    eprintln!("rarog-window is available only on Windows");
    std::process::ExitCode::FAILURE
}

#[cfg(test)]
mod source_tests {
    use super::WindowSource;

    #[test]
    fn caption_keeps_source_and_filters_untrusted_title_controls() {
        assert_eq!(
            super::window_caption("file", Some("Ка\0т\u{202e}алог\n")),
            "Rarog GPU — file — Каталог"
        );
        assert_eq!(super::window_caption("file", Some("")), "Rarog GPU — file");
    }

    #[test]
    fn deferred_script_requires_an_explicit_network_option() {
        let parse = |args: &[&str]| WindowSource::parse(args.iter().map(|arg| (*arg).into()));
        assert!(
            matches!(parse(&[]), Ok(WindowSource::File(path)) if path == "examples/hello.html")
        );
        assert!(matches!(
            parse(&["--url", "http://example.test/"]),
            Ok(WindowSource::Network { url, deferred_script: false }) if url == "http://example.test/"
        ));
        assert!(matches!(
            parse(&["--url", "http://example.test/", "--deferred-script"]),
            Ok(WindowSource::Network {
                deferred_script: true,
                ..
            })
        ));
        for args in [
            &["page.html", "--deferred-script"][..],
            &["--deferred-script"],
            &["--url", "--deferred-script"],
            &[
                "--url",
                "http://example.test/",
                "--deferred-script",
                "--deferred-script",
            ],
        ] {
            assert!(parse(args).is_err());
        }
    }

    #[test]
    #[cfg(not(feature = "spidermonkey-qualification"))]
    fn a_build_without_spidermonkey_rejects_the_opt_in() {
        let error = rarog_shell::remote::DocumentLoad::with_deferred_script()
            .err()
            .expect("an unavailable runtime must fail explicitly");
        assert!(error.to_string().contains("spidermonkey-qualification"));
    }
}
