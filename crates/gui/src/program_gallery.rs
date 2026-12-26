//! Read-only samples of program marks and shell glyphs, without a workspace.

use std::{cell::Cell, process::ExitCode, rc::Rc};

use gpui_kit::{
    component::{
        TitleBar,
        input::{Input, InputEvent, InputState},
    },
    prelude::*,
    *,
};
use rex_core::program::Program;

use crate::{
    DESKTOP_APP_ID,
    activity::TabMark,
    chrome::{client_frame_insets, frame_corner_radii, window_frame},
    desktop_theme::{self, DesktopTheme},
    header, icons,
    marks::{self, optical::Variant, tile_paint},
    scrollbars,
    settings::Settings,
    shell_roles::ShellRole,
    theme::{Theme, alpha, color},
    toolbar::{self, IconFocus, TabIconStyle},
    window_open,
    workspace::{is_dark, sync_component_theme},
};

const TITLE: &str = "Rex Ox — Program Gallery";
const FOCUS: IconFocus = IconFocus { tab_active: true, pane_focused: true };
const SAMPLE_WIDTH: f32 = 84.0;
const SAMPLE_HEIGHT: f32 = 48.0;
const SHELL_GLYPHS: [(&str, &str, Option<ShellRole>); 8] = [
    ("Terminal", "shell", None),
    ("Manual", "man", Some(ShellRole::Manual)),
    ("Sleep", "sleep", Some(ShellRole::Sleep)),
    ("Process monitor", "top", Some(ShellRole::Top)),
    ("System log", "journalctl", Some(ShellRole::Log)),
    ("Inhibit", "systemd-inhibit", Some(ShellRole::Inhibit)),
    ("Container", "distrobox", Some(ShellRole::Container)),
    ("Download", "wget", Some(ShellRole::Download)),
];

pub(crate) fn run(application: Application) -> ExitCode {
    let settings = Settings::load();
    let (_theme_reader, desktop_theme) = desktop_theme::start();
    let exit_code = Rc::new(Cell::new(ExitCode::SUCCESS));
    let launch_exit_code = exit_code.clone();
    application.with_assets(icons::AppIcons).run(move |cx| {
        gpui_kit::init(cx);
        desktop_theme.install(cx);
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(820.0), px(680.0)), cx)),
            window_min_size: Some(size(px(640.0), px(300.0))),
            app_id: Some(DESKTOP_APP_ID.into()),
            icon: icons::window_icon(cx.compositor_name()),
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Transparent,
            ..TitleBar::window_options()
        };
        match cx.open_window_sync(options, |window, cx| {
            window.set_window_title(TITLE);
            cx.new(|cx| Gallery::new(settings, window, cx))
        }) {
            Ok(_) => cx.activate(true),
            Err(error) => window_open::fail_launch("the program gallery", &error, &launch_exit_code, cx),
        }
    });
    exit_code.get()
}

struct Gallery {
    settings: Settings,
    theme: Theme,
    filter: Entity<InputState>,
    scroll: ScrollHandle,
}

impl Gallery {
    fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let theme = active_theme(&settings, window, cx);
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name or key"));
        filter.update(cx, |input, cx| input.focus(window, cx));
        cx.subscribe(&filter, |gallery, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                gallery.scroll.set_offset(Point::default());
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_appearance(window, Self::refresh_theme).detach();
        cx.observe_global_in::<DesktopTheme>(window, Self::refresh_theme).detach();
        Self { settings, theme, filter, scroll: ScrollHandle::new() }
    }

    fn refresh_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme = active_theme(&self.settings, window, cx);
        cx.notify();
    }
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.settings.effective_dark(is_dark(window.appearance()));
        let theme = self.theme.for_interface(self.settings.tint_with_theme, dark);
        let style = TabIconStyle { tint: self.settings.tab_icon_color, shell: self.settings.shell_icon_theme };
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let samples = Samples { interface: &theme, header: &self.theme, style, step: toolbar::stack_step(window) };
        let programs = section(
            "Programs",
            Program::ALL
                .into_iter()
                .filter(|p| matches_filter(p.name(), p.key(), &query))
                .map(|p| samples.row(p.name(), p.key(), Some(TabMark::Known(p)))),
            &theme,
        );
        let shells = section(
            "Shell glyphs",
            SHELL_GLYPHS
                .into_iter()
                .filter(|(name, key, _)| matches_filter(name, key, &query))
                .map(|(name, key, role)| samples.row(name, key, role.map(TabMark::Shell))),
            &theme,
        );
        let decorations = window.window_decorations();
        let radii = frame_corner_radii(decorations);
        let content = div()
            .id("program-gallery")
            .size_full()
            .flex()
            .flex_col()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .bg(color(theme.chrome))
            .text_color(color(theme.text))
            .font_family(".SystemUIFont")
            .text_size(px(13.0))
            .child(
                TitleBar::new()
                    .bg(color(theme.chrome))
                    .border_color(alpha(theme.text, 0.12))
                    .child(div().pl(px(4.0)).font_weight(FontWeight::SEMIBOLD).child("Program gallery")),
            )
            .child(
                div().flex_shrink_0().px(px(16.0)).py(px(12.0)).child(
                    div()
                        .max_w(px(380.0))
                        .rounded(px(6.0))
                        .bg(color(theme.raised))
                        .border_1()
                        .border_color(alpha(theme.text, 0.18))
                        .child(
                            Input::new(&self.filter)
                                .appearance(false)
                                .bordered(false)
                                .role(Role::SearchInput)
                                .aria_label("Filter by name or key"),
                        ),
                ),
            )
            .child(column_labels(&theme))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("program-gallery-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(px(16.0))
                            .pb(px(16.0))
                            .when(programs.is_none() && shells.is_none(), |d| {
                                d.child(div().py(px(14.0)).text_color(color(theme.muted)).child("No matching marks."))
                            })
                            .children(programs)
                            .children(shells)
                            .map(|d| crate::kinetic::list(d, &self.scroll)),
                    )
                    .child(scrollbars::vertical(&self.scroll, &theme)),
            );
        window_frame(content, &theme, decorations, client_frame_insets(decorations), window)
    }
}

fn active_theme(settings: &Settings, window: &Window, cx: &mut App) -> Theme {
    let system_dark = is_dark(window.appearance());
    let theme = settings.active_theme(system_dark);
    sync_component_theme(&theme, settings.tint_with_theme, settings.effective_dark(system_dark), cx);
    theme
}

fn matches_filter(name: &str, key: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(query) || key.to_lowercase().contains(query)
}

fn section(title: &'static str, rows: impl Iterator<Item = Div>, theme: &Theme) -> Option<Div> {
    let mut rows = rows.peekable();
    rows.peek()?;
    Some(
        div()
            .child(
                div()
                    .pt(px(14.0))
                    .pb(px(6.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(theme.text))
                    .child(title),
            )
            .children(rows),
    )
}

fn sample(element: impl IntoElement) -> Div {
    div().w(px(SAMPLE_WIDTH)).flex_shrink_0().flex().items_center().justify_center().child(element)
}

fn column_labels(theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .mx(px(16.0))
        .h(px(28.0))
        .border_b_1()
        .border_color(alpha(theme.text, 0.15))
        .text_color(color(theme.muted))
        .text_size(px(12.0))
        .child(div().flex_1().child("Name / key"))
        .children(["Tab", "Sidebar", "Pane header", "48 px", "Stack", "Color source"].map(sample))
}

struct Samples<'a> {
    interface: &'a Theme,
    header: &'a Theme,
    style: TabIconStyle,
    step: Pixels,
}

impl Samples<'_> {
    fn row(&self, name: &'static str, key: &'static str, mark: Option<TabMark>) -> Div {
        let theme = self.interface;
        let style = self.style;
        let tab = toolbar::tab_icon(theme, mark.as_ref(), FOCUS, style, true);
        // Sidebar rows paint their marks with a card group, as a tab does.
        let sidebar =
            toolbar::tab_icon_group(theme, std::slice::from_ref(&mark), FOCUS, None, style, self.step, 1.0, true);
        let large = toolbar::tab_icon_at_height(theme, mark.as_ref(), FOCUS, style, true, SAMPLE_HEIGHT);
        let header = header::gallery_icon(self.header, mark.as_ref(), style);
        let source = match mark {
            Some(TabMark::Known(p)) if marks::has_artwork(p) && toolbar::icon_tinted(style.tint, true, true) => {
                Some(source_sample(p))
            }
            _ => None,
        };
        let mut companions = [Program::Git, Program::Tilt, Program::Vim]
            .into_iter()
            .map(|p| Some(TabMark::Known(p)))
            .filter(|p| *p != mark);
        let (first, second) = (companions.next().unwrap(), companions.next().unwrap());
        let stack = toolbar::tab_icon_group(theme, &[mark, first, second], FOCUS, None, style, self.step, 1.0, true);
        div()
            .h(px(SAMPLE_HEIGHT + 12.0))
            .flex()
            .items_center()
            .border_t_1()
            .border_color(alpha(theme.text, 0.10))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr(px(8.0))
                    .child(div().truncate().child(name))
                    .child(div().truncate().text_size(px(11.0)).text_color(color(theme.muted)).child(key)),
            )
            .child(sample(tab))
            .children(sidebar.map(sample))
            .child(sample(
                div()
                    .w(px(52.0))
                    .h(px(28.0))
                    .rounded(px(4.0))
                    .bg(color(self.header.bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(header),
            ))
            .child(sample(large))
            .children(stack.map(sample))
            .child(sample(div().children(source)))
    }
}

fn source_sample(program: Program) -> impl IntoElement {
    let dimensions = tile_paint::dimensions(SAMPLE_HEIGHT);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            if !bounds.intersect(&window.content_mask().bounds).is_empty() {
                let tile = tile_paint::centered(bounds, dimensions, window);
                let glyph = tile_paint::glyph_bounds(tile, program, Variant::Colour, window);
                marks::artwork::paint(program, glyph, window, cx);
            }
        },
    )
    .w(dimensions.width)
    .h(dimensions.height)
}
