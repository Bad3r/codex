//! Optional TextMate colors for the interface. An omitted channel inherits its widget default.

use std::cell::RefCell;
use std::collections::HashMap;

use ratatui::style::Color;
use ratatui::style::Style;
use syntect::highlighting::Highlighter;
use syntect::parsing::Scope;

use crate::render::highlight::convert_syntect_color;
use crate::render::highlight::current_syntax_theme;
use crate::render::highlight::syntax_theme_revision;
use crate::terminal_palette::StdoutColorLevel;
use crate::terminal_palette::best_color;
use crate::terminal_palette::default_bg;
use crate::terminal_palette::effective_stdout_color_level;

#[derive(Default)]
struct ScopeStyles {
    revision: u64,
    styles: HashMap<&'static str, Option<Style>>,
}

thread_local! {
    static SCOPE_STYLES: RefCell<ScopeStyles> = RefCell::default();
}

pub(crate) fn ui_style(name: &'static str) -> Option<Style> {
    if !matches!(
        effective_stdout_color_level(),
        StdoutColorLevel::TrueColor | StdoutColorLevel::Ansi256
    ) {
        return None;
    }

    let mut style = SCOPE_STYLES.with_borrow_mut(|cached| {
        let revision = syntax_theme_revision();
        if cached.revision != revision {
            cached.revision = revision;
            cached.styles.clear();
        }
        *cached.styles.entry(name).or_insert_with(|| {
            let theme = current_syntax_theme();
            let scope = Scope::new(name).ok()?;
            let settings = Highlighter::new(&theme).style_mod_for_stack(&[scope]);
            let fg = settings.foreground.and_then(convert_syntect_color);
            let bg = settings.background.and_then(convert_syntect_color);
            (fg.is_some() || bg.is_some()).then_some(Style {
                fg,
                bg,
                ..Style::default()
            })
        })
    })?;

    let quantize = |color| match color {
        Color::Rgb(r, g, b) => best_color((r, g, b)),
        color => color,
    };
    style.fg = style.fg.map(quantize);
    style.bg = style.bg.map(quantize);
    Some(style)
}

pub(super) fn themed_style(scope: &'static str, fallback: Style) -> Style {
    ui_style(scope).map_or(fallback, |style| fallback.patch(style))
}

/// Patches a theme over a prompt fill. A themed fill without a themed foreground gets the
/// readable foreground the default fill would have, computed against the themed fill.
pub(super) fn themed_fill(fallback: Style, theme: Style) -> Style {
    let fallback = match theme.bg {
        Some(background) => Style {
            fg: super::painted_prompt_style(background).fg,
            bg: Some(background),
            ..fallback
        },
        None => fallback,
    };
    fallback.patch(theme)
}

pub(crate) fn composer_style() -> Style {
    let surface = ui_style("codex.ui.surface").unwrap_or_default();
    let prompt = ui_style("codex.ui.prompt").unwrap_or_default();
    themed_fill(super::draft_prompt_style(), surface.patch(prompt))
}

pub(crate) fn composer_bg_rgb() -> (u8, u8, u8) {
    let background = ui_style("codex.ui.prompt")
        .and_then(|style| style.bg)
        .or_else(|| ui_style("codex.ui.surface").and_then(|style| style.bg));
    background
        .and_then(|color| super::background_rgb(Some(color)))
        .or_else(|| default_bg().map(super::user_message_bg_rgb))
        .unwrap_or((48, 48, 48))
}

#[cfg(test)]
mod tests;
