use super::*;
use crate::bottom_pane::LocalImageAttachment;
use crate::bottom_pane::TextArea;
use crate::pets::ImageProtocol;
use crate::render::highlight::set_syntax_theme;
use crate::terminal_palette::rgb_color;
use crate::terminal_palette::with_test_default_colors;
use crate::terminal_probe::DefaultColors;
use crate::transcript_image::composer::ComposerImages;
use crate::tui::FrameRequester;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use syntect::highlighting::Color as ThemeColor;
use syntect::highlighting::StyleModifier;
use syntect::highlighting::Theme;
use syntect::highlighting::ThemeItem;

fn item(name: &str, foreground: Option<ThemeColor>, background: Option<ThemeColor>) -> ThemeItem {
    ThemeItem {
        scope: name.parse().unwrap(),
        style: StyleModifier {
            foreground,
            background,
            ..StyleModifier::default()
        },
    }
}

fn preview(items: Vec<ThemeItem>) {
    set_syntax_theme(Theme {
        scopes: items,
        ..Theme::default()
    });
}

#[test]
fn partial_scopes_follow_theme_changes_and_preserve_fallbacks() {
    let surface = ThemeColor {
        r: 36,
        g: 47,
        b: 58,
        a: 255,
    };
    let prompt = ThemeColor {
        r: 91,
        g: 82,
        b: 73,
        a: 255,
    };
    with_test_default_colors(None, || {
        preview(vec![
            item("codex.ui.surface", None, Some(surface)),
            item("codex.ui.prompt", Some(prompt), None),
        ]);
        assert_eq!(
            draft_prompt_style(),
            Style::default()
                .fg(rgb_color((91, 82, 73)))
                .bg(rgb_color((36, 47, 58)))
        );
        assert_eq!(composer_bg_rgb(), (36, 47, 58));
        preview(vec![
            item("codex.ui.surface", Some(surface), Some(surface)),
            item("codex.ui.prompt", None, Some(prompt)),
        ]);
        assert_eq!(
            draft_prompt_style(),
            Style::default()
                .fg(rgb_color((36, 47, 58)))
                .bg(rgb_color((91, 82, 73)))
        );
        assert_eq!(composer_bg_rgb(), (91, 82, 73));
        preview(vec![]);
        assert_eq!(draft_prompt_style(), Style::default());
        assert_eq!(composer_bg_rgb(), (48, 48, 48));
    });
    with_test_default_colors(
        DefaultColors {
            fg: (255, 255, 255),
            bg: (18, 19, 20),
        },
        || {
            assert_eq!(composer_bg_rgb(), (46, 47, 48));
        },
    );
}

#[test]
fn themed_fills_without_a_foreground_stay_readable() {
    let light = ThemeColor {
        r: 230,
        g: 230,
        b: 230,
        a: 255,
    };
    with_test_default_colors(
        DefaultColors {
            fg: (255, 255, 255),
            bg: (18, 19, 20),
        },
        || {
            for (scope, style) in [
                ("codex.ui.prompt", draft_prompt_style as fn() -> Style),
                ("codex.ui.history", super::super::history_prompt_style),
            ] {
                preview(vec![item(scope, None, Some(light))]);
                let style = style();
                let background = super::super::explicit_rgb(style.bg.unwrap()).unwrap();
                let foreground = super::super::explicit_rgb(style.fg.unwrap()).unwrap();
                assert!(crate::color::is_light(background), "{scope}: {style:?}");
                assert!(!crate::color::is_light(foreground), "{scope}: {style:?}");
            }
        },
    );
    preview(vec![]);
}

#[tokio::test]
async fn transparent_thumbnail_uses_the_prompt_fill_after_a_theme_change() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transparent.png");
    image::RgbaImage::new(1, 1).save(&path).unwrap();
    let attachments = [LocalImageAttachment {
        placeholder: "[Image #1]".to_owned(),
        path,
    }];
    let (draw, mut draws) = tokio::sync::broadcast::channel(1);
    let frames = FrameRequester::new(draw);
    let area = Rect::new(0, 0, 12, 4);
    let mut buf = Buffer::empty(area);
    let textarea = TextArea::new();
    let mut previous = None;
    for (scope, r) in [("codex.ui.surface", 36), ("codex.ui.prompt", 91)] {
        preview(vec![item(
            scope,
            None,
            Some(ThemeColor {
                r,
                g: 47,
                b: 58,
                a: 255,
            }),
        )]);
        let images = with_test_default_colors(None, || {
            ComposerImages::for_terminal(
                ImageProtocol::Kitty,
                /*cell_size*/ None,
                previous,
                &frames,
            )
            .unwrap()
        });
        images.render(area, &mut buf, &attachments, &textarea);
        tokio::time::timeout(std::time::Duration::from_secs(5), draws.recv())
            .await
            .unwrap()
            .unwrap();
        images.render(area, &mut buf, &attachments, &textarea);
        let pixel = images.placements.borrow()[0].image.pixels.get_pixel(1, 1).0;
        assert_eq!(pixel, [r, 47, 58, 255]);
        previous = Some(images);
    }
}
