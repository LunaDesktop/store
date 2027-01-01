//! Rysowanie i obsługa wejścia Luna Store.
//!
//! Układ liczymy w jednym miejscu ([`layout`]) i używamy go zarówno do rysowania,
//! jak i do trafień — dzięki temu przyciski na kartach nie „rozjeżdżają się”
//! względem tego, co widać. Lista jest wirtualizowana: rysujemy tylko widoczne
//! wiersze, więc nawet katalog `apt` ze 100 000 pakietów przewija się płynnie.

use std::time::SystemTime;

use libluna_core::style::weight;
use libluna_core::{
    ButtonState, Color, Event, IconTheme, Insets, KeyEvent, Point, PointerButton, Rect, Size,
    Theme,
};
use libluna_render::{Scene, TextLayout};
use libluna_widgets::{
    clipboard_command, edge_scrollbar_viewport, frosted_bg, paint_icon_themed, paint_panel_edge,
    paint_panel_shadow, scrollbar_hover_at, sidebar_icon, AlertDialog, Button, ButtonVariant,
    ControlsSide, HeaderBar, IconName, PaintCtx, PreferencesGroup, ScrollDrag, Spinner, Surface,
    TextClipboardCommand, ViewMode, WindowControl,
};

use crate::app::{source_icon, App, OpRecord, Page};
use crate::model::Package;
use crate::worker::ActionKind;

const SIDEBAR_W: f64 = 236.0;
const CONTENT_PAD: f64 = 28.0;
const HEADER_BTN: f64 = 32.0;
const HEADER_SEARCH_H: f64 = 32.0;
const UPDATE_ALL_W: f64 = 132.0;
const CARD_H: f64 = 152.0;
const CARD_GAP: f64 = 16.0;
const MIN_CARD_W: f64 = 260.0;
const LIST_ROW_H: f64 = 72.0;
const LIST_GAP: f64 = 8.0;
const SCROLL_STEP: f64 = 64.0;

/// Geometria okna.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub header: Rect,
    pub sidebar: Rect,
    pub nav: Rect,
    pub content: Rect,
    pub title: Rect,
    /// Przełącznik paska bocznego w headerbarze.
    pub sidebar_toggle: Rect,
    /// Historia: wstecz / dalej.
    pub back: Rect,
    pub forward: Rect,
    /// Pole wyszukiwania w headerbarze.
    pub search: Rect,
    /// Przycisk lupy (pokazuje/chowa pole wyszukiwania — jak w Plikach).
    pub search_toggle: Rect,
    /// Przełącznik trybu zaznaczania wielu pakietów.
    pub select: Rect,
    /// Odświeżanie w headerbarze.
    pub refresh: Rect,
    /// Pasek „Zainstaluj wszystkie” (widoczny w trybie zaznaczania).
    pub selection: Rect,
    /// Siatka / lista.
    pub view: Rect,
    /// Menu ☰ w headerbarze.
    pub menu: Rect,
    pub update_all: Rect,
    pub status: Rect,
    /// Chipy kategorii na stronie „Plugins” (puste, gdy niedostępne).
    pub chips: Rect,
    pub viewport: Rect,
}

pub fn layout(size: Size, theme: &Theme, sidebar_visible: bool, select_mode: bool) -> Layout {
    layout_for(size, theme, sidebar_visible, select_mode, false)
}

pub fn layout_for(
    size: Size,
    theme: &Theme,
    sidebar_visible: bool,
    select_mode: bool,
    show_chips: bool,
) -> Layout {
    let header = Rect::from_xywh(0.0, 0.0, size.width, theme.metrics.headerbar.height);
    let sidebar_w = if sidebar_visible {
        SIDEBAR_W.min((size.width * 0.34).max(200.0))
    } else {
        0.0
    };
    let sidebar = Rect::from_xywh(
        0.0,
        header.bottom(),
        sidebar_w,
        (size.height - header.height()).max(0.0),
    );
    let nav = Rect::from_xywh(
        sidebar.x() + 8.0,
        sidebar.y() + 8.0,
        (sidebar.width() - 16.0).max(0.0),
        (sidebar.height() - 42.0).max(0.0),
    );
    let content = Rect::from_xywh(
        sidebar.right(),
        header.bottom(),
        (size.width - sidebar.width()).max(0.0),
        (size.height - header.height()).max(0.0),
    );
    let pad = CONTENT_PAD.min((content.width() * 0.07).max(16.0));
    let title = Rect::from_xywh(
        content.x() + pad,
        content.y() + 18.0,
        (content.width() - 2.0 * pad).max(0.0),
        52.0,
    );
    let update_all = Rect::from_xywh(
        (title.right() - UPDATE_ALL_W).max(title.x()),
        title.y() + 8.0,
        UPDATE_ALL_W,
        34.0,
    );
    let status = Rect::from_xywh(title.x(), title.bottom() + 2.0, title.width(), 20.0);
    let selection_h = 48.0;
    let selection = Rect::from_xywh(
        title.x(),
        content.bottom() - 16.0 - selection_h,
        title.width(),
        selection_h,
    );
    let chips = if show_chips {
        Rect::from_xywh(title.x(), status.bottom() + 6.0, title.width(), 30.0)
    } else {
        Rect::from_xywh(title.x(), status.bottom() + 6.0, 0.0, 0.0)
    };
    let viewport_top = if show_chips {
        chips.bottom() + 8.0
    } else {
        status.bottom() + 6.0
    };
    let viewport_bottom = if select_mode {
        selection.y() - 8.0
    } else {
        content.bottom() - 16.0
    };
    let viewport = Rect::from_xywh(
        title.x(),
        viewport_top,
        title.width(),
        (viewport_bottom - viewport_top).max(0.0),
    );

    // Pasek tytułu w stylu Luna Files: kontrolki po prawej, treść między nimi.
    let header_content = HeaderBar::new()
        .controls(ControlsSide::Right)
        .controls_layout(header, theme)
        .content;
    let cy = header.center().y;
    let sidebar_toggle = Rect::from_xywh(
        header_content.x(),
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let back = Rect::from_xywh(
        sidebar_toggle.right() + 2.0,
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let forward = Rect::from_xywh(
        back.right() + 2.0,
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let menu = Rect::from_xywh(
        header_content.right() - HEADER_BTN,
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let view = Rect::from_xywh(
        menu.x() - HEADER_BTN - 2.0,
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let search_toggle = Rect::from_xywh(
        view.x() - HEADER_BTN - 2.0,
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let select = Rect::from_xywh(
        search_toggle.x() - HEADER_BTN - 2.0,
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let refresh = Rect::from_xywh(
        select.x() - HEADER_BTN - 2.0,
        cy - HEADER_BTN / 2.0,
        HEADER_BTN,
        HEADER_BTN,
    );
    let search_x = forward.right() + 8.0;
    let search = Rect::from_xywh(
        search_x,
        cy - HEADER_SEARCH_H / 2.0,
        (refresh.x() - 8.0 - search_x).max(40.0),
        HEADER_SEARCH_H,
    );

    Layout {
        header,
        sidebar,
        nav,
        content,
        title,
        sidebar_toggle,
        back,
        forward,
        search,
        search_toggle,
        select,
        refresh,
        selection,
        view,
        menu,
        update_all,
        status,
        chips,
        viewport,
    }
}

fn grid_cols(width: f64) -> usize {
    (((width + CARD_GAP) / (MIN_CARD_W + CARD_GAP)).floor() as usize).max(1)
}

fn grid_card_width(viewport_w: f64) -> f64 {
    let cols = grid_cols(viewport_w);
    ((viewport_w - CARD_GAP * (cols.saturating_sub(1)) as f64) / cols as f64).max(120.0)
}

fn item_cols(app: &App, viewport_w: f64) -> usize {
    match app.view_mode {
        ViewMode::Grid => grid_cols(viewport_w),
        ViewMode::List => 1,
    }
}

fn item_height(app: &App) -> f64 {
    match app.view_mode {
        ViewMode::Grid => CARD_H,
        ViewMode::List => LIST_ROW_H,
    }
}

fn item_gap(app: &App) -> f64 {
    match app.view_mode {
        ViewMode::Grid => CARD_GAP,
        ViewMode::List => LIST_GAP,
    }
}

fn item_width(app: &App, viewport_w: f64) -> f64 {
    match app.view_mode {
        ViewMode::Grid => grid_card_width(viewport_w),
        ViewMode::List => viewport_w,
    }
}

fn item_rect(app: &App, lay: &Layout, view_index: usize, offset: f64) -> Rect {
    let cols = item_cols(app, lay.viewport.width());
    let width = item_width(app, lay.viewport.width());
    let gap = item_gap(app);
    let height = item_height(app);
    let row = view_index / cols;
    let col = view_index % cols;
    Rect::from_xywh(
        lay.viewport.x() + col as f64 * (width + gap),
        lay.viewport.y() - offset + row as f64 * (height + gap),
        width,
        height,
    )
}

fn items_content_height(app: &App, view_len: usize, lay: &Layout) -> f64 {
    let cols = item_cols(app, lay.viewport.width());
    let rows = view_len.div_ceil(cols);
    if rows == 0 {
        0.0
    } else {
        let height = item_height(app);
        rows as f64 * (height + item_gap(app)) - item_gap(app)
    }
}

fn item_at(app: &App, lay: &Layout, point: Point) -> Option<usize> {
    if !lay.viewport.contains(point) {
        return None;
    }
    let offset = app.scroll.offset().min(app.scroll.max_offset(lay.viewport));
    let cols = item_cols(app, lay.viewport.width());
    let row_h = item_height(app) + item_gap(app);
    let row = ((point.y - lay.viewport.y() + offset) / row_h).floor() as usize;
    let start = row.saturating_mul(cols);
    let end = (start + cols).min(app.view.len());
    (start..end).find(|index| item_rect(app, lay, *index, offset).contains(point))
}

fn action_size(theme: &Theme, text: &dyn TextLayout, label: &str) -> (f64, f64) {
    let button = Button::new(label);
    let width = button.width(text, theme).max(78.0);
    let height = theme.metrics.button.height.min(36.0);
    (width, height)
}

fn card_action_rect(card: Rect, theme: &Theme, text: &dyn TextLayout, label: &str) -> Rect {
    let (width, height) = action_size(theme, text, label);
    Rect::from_xywh(
        card.right() - 16.0 - width,
        card.bottom() - 16.0 - height,
        width,
        height,
    )
}

fn list_action_rect(row: Rect, theme: &Theme, text: &dyn TextLayout, label: &str) -> Rect {
    let (width, height) = action_size(theme, text, label);
    Rect::from_xywh(
        row.right() - 16.0 - width,
        row.center().y - height / 2.0,
        width,
        height,
    )
}

/// Przycisk akcji karty/wiersza — wspólny dla rysowania i trafień.
fn item_action_rect(
    app: &App,
    card: Rect,
    theme: &Theme,
    text: &dyn TextLayout,
    label: &str,
) -> Rect {
    match app.view_mode {
        ViewMode::Grid => card_action_rect(card, theme, text, label),
        ViewMode::List => list_action_rect(card, theme, text, label),
    }
}

fn card_label(app: &App, package: &Package) -> String {
    if package.has_update() {
        app.tr("Update")
    } else if package.is_installed() {
        app.tr("Details")
    } else {
        app.tr("Install")
    }
}

fn card_variant(package: &Package) -> ButtonVariant {
    if package.has_update() || !package.is_installed() {
        ButtonVariant::Suggested
    } else {
        ButtonVariant::Default
    }
}

fn page_title(app: &App) -> String {
    if !app.search.text().trim().is_empty() {
        return app.tr("Search results");
    }
    match &app.page {
        Page::Featured => app.tr("Featured"),
        Page::All => app.tr("All apps"),
        Page::Installed => app.tr("Installed"),
        Page::Updates => app.tr("Updates"),
        Page::Plugins => app.tr("Plugins"),
        Page::Status => app.tr("Status"),
        Page::Source(source) => app.repo_name(source).to_owned(),
    }
}

fn page_subtitle(app: &App) -> String {
    if !app.search.text().trim().is_empty() {
        return format!("{} {}", app.view.len(), app.tr("packages"));
    }
    match &app.page {
        Page::Featured => app.tr("Curated picks from your sources"),
        Page::All => format!("{} {}", app.view.len(), app.tr("packages")),
        Page::Installed => format!("{} {}", app.view.len(), app.tr("installed packages")),
        Page::Updates => {
            let count = app.update_count();
            if count == 0 {
                app.tr("Everything is up to date")
            } else {
                format!("{count} {}", app.tr("updates available"))
            }
        }
        Page::Plugins => format!("{} {}", app.view.len(), app.tr("plugins")),
        Page::Status => app.tr("Background updates and recent operations"),
        Page::Source(source) => {
            let backend = app
                .repos
                .iter()
                .find(|repo| repo.cfg.id == *source)
                .map(|repo| repo.cfg.backend.as_str())
                .unwrap_or("");
            format!("{} · {}", backend, app.view.len())
        }
    }
}

fn page_icon(app: &App) -> libluna_widgets::IconName {
    if !app.search.text().trim().is_empty() {
        return libluna_widgets::IconName::Search;
    }
    match &app.page {
        Page::Featured => libluna_widgets::IconName::Star,
        Page::All => libluna_widgets::IconName::Store,
        Page::Installed => libluna_widgets::IconName::Check,
        Page::Updates => libluna_widgets::IconName::Clock,
        Page::Plugins => libluna_widgets::IconName::Archive,
        Page::Status => libluna_widgets::IconName::Info,
        Page::Source(source) => app
            .repos
            .iter()
            .find(|repo| repo.cfg.id == *source)
            .map(|repo| source_icon(repo.cfg.backend))
            .unwrap_or(libluna_widgets::IconName::Archive),
    }
}

const CHIP_H: f64 = 30.0;
const CHIP_PAD_X: f64 = 12.0;
const CHIP_GAP: f64 = 8.0;

fn show_category_chips(app: &App) -> bool {
    app.page == Page::Plugins && app.search.text().trim().is_empty()
}

fn category_chips(
    app: &App,
    theme: &Theme,
    text: &dyn TextLayout,
    area: Rect,
) -> Vec<(Option<String>, String, Rect)> {
    let size = theme.typography.caption.size;
    let mut entries: Vec<(Option<String>, String)> = vec![(None, app.tr("All"))];
    for category in app.plugin_categories() {
        let label = app.tr(&category);
        entries.push((Some(category), label));
    }
    let mut out = Vec::new();
    let mut x = area.x();
    let h = area.height().min(CHIP_H);
    let y = area.y() + (area.height() - h) / 2.0;
    for (category, label) in entries {
        let text_w = text.measure(&label, size, weight::MEDIUM).width;
        let width = (text_w + 2.0 * CHIP_PAD_X).max(44.0);
        if x + width > area.right() + 0.5 {
            break;
        }
        out.push((category, label, Rect::from_xywh(x, y, width, h)));
        x += width + CHIP_GAP;
    }
    out
}

fn category_chip_at(
    app: &App,
    lay: &Layout,
    theme: &Theme,
    text: &dyn TextLayout,
    point: Point,
) -> Option<Option<String>> {
    category_chips(app, theme, text, lay.chips)
        .into_iter()
        .find(|(_, _, rect)| rect.contains(point))
        .map(|(category, _, _)| category)
}

fn paint_category_chips(app: &App, ctx: &mut PaintCtx, lay: &Layout) {
    if lay.chips.is_empty() {
        return;
    }
    let colors = ctx.theme.colors;
    let size = ctx.theme.typography.caption.size;
    let chips = category_chips(app, ctx.theme, ctx.text, lay.chips);
    ctx.scene.push_clip(lay.chips);
    for (category, label, rect) in chips {
        let active = app.plugin_category == category;
        let hovered = app.pointer.is_some_and(|p| rect.contains(p));
        let radius = rect.height() / 2.0;
        if active {
            ctx.scene.fill_rounded_rect(rect, radius, colors.accent);
        } else {
            ctx.scene.fill_rounded_rect(
                rect,
                radius,
                if hovered {
                    colors.shade
                } else {
                    colors.card_bg
                },
            );
            ctx.scene
                .stroke_rounded_rect(rect, radius, 1.0, colors.border);
        }
        let color = if active {
            colors.accent_fg
        } else {
            colors.text
        };
        ctx.label_left(
            rect.x() + CHIP_PAD_X,
            rect.center().y,
            &label,
            size,
            weight::MEDIUM,
            color,
        );
    }
    ctx.scene.pop_clip();
}

pub fn paint(app: &App, scene: &mut Scene, size: Size, theme: &Theme, text: &dyn TextLayout) {
    let show_chips = show_category_chips(app);
    let lay = layout_for(
        size,
        theme,
        app.sidebar_visible,
        app.select_mode,
        show_chips,
    );
    let mut ctx = PaintCtx::new(scene, theme, text);
    let colors = theme.colors;
    let caption = theme.typography.caption;

    ctx.scene.fill_rect(Rect::from_size(size), colors.window_bg);

    // Sidebar + nawigacja.
    if app.sidebar_visible {
        ctx.scene.fill_rect(lay.sidebar, colors.sidebar_bg);
        ctx.scene.fill_rect(
            Rect::from_xywh(
                lay.sidebar.right() - 1.0,
                lay.sidebar.y(),
                1.0,
                lay.sidebar.height(),
            ),
            colors.border,
        );
        ctx.scene.push_clip(lay.nav);
        app.nav.paint(&mut ctx, lay.nav);
        ctx.scene.pop_clip();
        ctx.label_left(
            lay.sidebar.x() + 16.0,
            lay.sidebar.bottom() - 14.0,
            &format!("Luna Store {}", env!("CARGO_PKG_VERSION")),
            caption.size,
            weight::NORMAL,
            colors.dim_text,
        );
    }

    // Nagłówek okna (CSD) — styl Luna Files: kontrolki i treść w jednym wierszu.
    HeaderBar::new()
        .controls(ControlsSide::Right)
        .paint(&mut ctx, lay.header, app.hover_control);

    paint_header_button(&mut ctx, lay.sidebar_toggle, app.hover_sidebar, false);
    sidebar_icon(
        &mut ctx,
        colors.text,
        lay.sidebar_toggle,
        app.sidebar_visible,
    );

    let back_enabled = app.can_go_back();
    if back_enabled {
        paint_header_button(&mut ctx, lay.back, app.hover_back, false);
    }
    paint_icon_themed(
        &mut ctx,
        libluna_widgets::IconName::ChevronLeft,
        lay.back.deflate(Insets::splat(7.0)),
        if back_enabled {
            colors.text
        } else {
            colors.dim_text.scale_alpha(0.45)
        },
        IconTheme::Monochrome,
    );
    let forward_enabled = app.can_go_forward();
    if forward_enabled {
        paint_header_button(&mut ctx, lay.forward, app.hover_forward, false);
    }
    paint_icon_themed(
        &mut ctx,
        libluna_widgets::IconName::ChevronRight,
        lay.forward.deflate(Insets::splat(7.0)),
        if forward_enabled {
            colors.text
        } else {
            colors.dim_text.scale_alpha(0.45)
        },
        IconTheme::Monochrome,
    );

    if app.search_active {
        app.search.paint(&mut ctx, lay.search);
    }
    paint_header_button(
        &mut ctx,
        lay.search_toggle,
        app.hover_search,
        app.search_active,
    );
    paint_icon_themed(
        &mut ctx,
        IconName::Search,
        lay.search_toggle.deflate(Insets::splat(6.0)),
        if app.search_active {
            colors.accent
        } else {
            colors.text
        },
        IconTheme::Monochrome,
    );

    paint_header_button(&mut ctx, lay.refresh, app.hover_refresh, false);
    let refresh_color = if app.working.is_some() {
        colors.dim_text.scale_alpha(0.5)
    } else {
        colors.text
    };
    paint_icon_themed(
        &mut ctx,
        IconName::Refresh,
        lay.refresh.deflate(Insets::splat(6.0)),
        refresh_color,
        IconTheme::Monochrome,
    );

    paint_header_button(&mut ctx, lay.select, app.hover_select, app.select_mode);
    paint_icon_themed(
        &mut ctx,
        IconName::Check,
        lay.select.deflate(Insets::splat(6.0)),
        if app.select_mode {
            colors.accent
        } else {
            colors.text
        },
        IconTheme::Monochrome,
    );

    paint_header_button(&mut ctx, lay.view, app.hover_view, false);
    // Ikona pokazuje bieżący tryb; kliknięcie przełącza siatkę/listę.
    let view_icon = match app.view_mode {
        libluna_widgets::ViewMode::Grid => libluna_widgets::IconName::Grid,
        libluna_widgets::ViewMode::List => libluna_widgets::IconName::List,
    };
    paint_icon_themed(
        &mut ctx,
        view_icon,
        lay.view.deflate(Insets::splat(6.0)),
        colors.text,
        IconTheme::Monochrome,
    );

    paint_header_button(&mut ctx, lay.menu, app.hover_menu, app.menu_open);
    paint_icon_themed(
        &mut ctx,
        libluna_widgets::IconName::Menu,
        lay.menu.deflate(Insets::splat(6.0)),
        if app.menu_open {
            colors.accent
        } else {
            colors.text
        },
        IconTheme::Monochrome,
    );

    // Tytuł strony — duża kafelkowa ikona + nagłówek w stylu libadwaita.
    let icon_tile = Rect::from_xywh(lay.title.x(), lay.title.y() + 9.0, 34.0, 34.0);
    paint_icon_tile(&mut ctx, icon_tile, page_icon(app), colors.accent);
    let updates = app.update_count();
    let title_space = if app.page == Page::Updates && updates > 0 {
        lay.title.width() - 46.0 - UPDATE_ALL_W - 12.0
    } else {
        lay.title.width() - 46.0
    };
    let title = page_title(app);
    let title_size = theme.typography.title.size;
    let title = elide(
        &ctx,
        &title,
        title_space.max(40.0),
        title_size,
        weight::BOLD,
    );
    ctx.label_left(
        lay.title.x() + 46.0,
        lay.title.y() + 18.0,
        &title,
        title_size,
        weight::BOLD,
        colors.text,
    );
    let subtitle = elide(
        &ctx,
        &page_subtitle(app),
        (lay.title.width() - 46.0).max(40.0),
        caption.size,
        weight::NORMAL,
    );
    ctx.label_left(
        lay.title.x() + 46.0,
        lay.title.y() + 41.0,
        &subtitle,
        caption.size,
        weight::NORMAL,
        colors.dim_text,
    );

    // „Aktualizuj wszystko” tylko tam, gdzie ma sens.
    if app.page == Page::Updates && updates > 0 {
        let mut button = Button::new(app.tr("Update all"))
            .variant(ButtonVariant::Suggested)
            .enabled(app.working.is_none());
        button.set_hovered(app.hover_update_all);
        button.paint(&mut ctx, lay.update_all);
    }

    paint_status_line(app, &mut ctx, &lay);

    if show_chips {
        paint_category_chips(app, &mut ctx, &lay);
    }

    if app.select_mode {
        paint_selection_bar(app, &mut ctx, &lay);
    }

    if app.page == Page::Status && app.search.text().trim().is_empty() {
        paint_status_view(app, &mut ctx, &lay);
    } else if let Some(page) = app.status_page() {
        page.paint(&mut ctx, lay.viewport);
    } else {
        paint_items(app, &mut ctx, &lay);
    }

    if app.sheet.is_open() || app.sheet.progress() > 0.001 {
        app.sheet.paint(&mut ctx, size);
        paint_details(app, &mut ctx, size);
    }
    if let Some(panel) = menu_panel(app, &lay, size, theme, text) {
        app.menu.paint(&mut ctx, panel);
    }
    app.toast.paint(&mut ctx, size);
    if let Some(about) = &app.about {
        about.paint(&mut ctx, size);
    }
    if let Some(config) = &app.config_info {
        config.paint(&mut ctx, size);
    }
    if let Some(confirm) = &app.confirm_update_all {
        confirm.paint(&mut ctx, size);
    }
    if let Some(rollback) = &app.rollback {
        rollback.dialog.paint(&mut ctx, size);
    }
    if let Some(info) = &app.info {
        info.paint(&mut ctx, size);
    }
    if app.auth.is_some() {
        paint_auth(app, &mut ctx, size);
    }
}

fn paint_header_button(ctx: &mut PaintCtx, rect: Rect, hover: bool, active: bool) {
    let colors = ctx.theme.colors;
    if active {
        ctx.scene.fill_rounded_rect(
            rect,
            ctx.theme.radius.small,
            colors.accent.scale_alpha(0.16),
        );
    } else if hover {
        ctx.scene
            .fill_rounded_rect(rect, ctx.theme.radius.small, colors.shade);
    }
}

/// Kafelkowa ikona (delikatne tło w kolorze akcentu).
fn paint_icon_tile(ctx: &mut PaintCtx, rect: Rect, icon: IconName, color: Color) {
    let theme = *ctx.theme;
    ctx.scene
        .fill_rounded_rect(rect, theme.radius.medium, color.scale_alpha(0.14));
    let inset = (rect.width() * 0.24).max(7.0);
    paint_icon_themed(
        ctx,
        icon,
        rect.deflate(Insets::splat(inset)),
        color,
        IconTheme::Monochrome,
    );
}

/// Tło karty/wiersza: karta z delikatnym akcentem po najechaniu i wyraźniejszą ramką.
fn paint_item_surface(
    ctx: &mut PaintCtx,
    rect: Rect,
    radius: f64,
    hovered: bool,
    selected: bool,
    theme: &Theme,
) {
    let colors = theme.colors;
    let glass = libluna_widgets::glass::enabled(theme);
    if glass {
        paint_panel_shadow(ctx, rect, radius);
    }
    let fill = if glass {
        frosted_bg(theme, colors.card_bg)
    } else {
        colors.card_bg
    };
    ctx.scene.fill_rounded_rect(rect, radius, fill);
    if selected {
        ctx.scene
            .fill_rounded_rect(rect, radius, colors.accent.scale_alpha(0.08));
    } else if hovered {
        ctx.scene
            .fill_rounded_rect(rect, radius, colors.accent.scale_alpha(0.04));
    }
    let (width, border) = if selected {
        (2.0, colors.accent)
    } else if hovered {
        (1.0, colors.accent.scale_alpha(0.45))
    } else {
        (1.0, colors.border)
    };
    ctx.scene.stroke_rounded_rect(rect, radius, width, border);
    if glass {
        paint_panel_edge(ctx, rect, radius);
    }
}

/// Etykieta przycisku zbiorczego z liczbą pakietów do zrobienia.
fn install_all_label(app: &App) -> String {
    app.tr_args(
        "Install all ({n})",
        &[("n", &app.actionable_count().to_string())],
    )
}

/// Prostokąty przycisków paska zaznaczania (wspólne dla rysowania i trafień).
fn selection_buttons(app: &App, bar: Rect, theme: &Theme, text: &dyn TextLayout) -> (Rect, Rect) {
    let height = theme.metrics.button.height;
    let install_label = install_all_label(app);
    let clear_label = app.tr("Clear selection");
    let install_w = Button::new(&install_label).width(text, theme).max(150.0);
    let clear_w = Button::new(&clear_label).width(text, theme).max(110.0);
    let install = Rect::from_xywh(
        bar.right() - 16.0 - install_w,
        bar.center().y - height / 2.0,
        install_w,
        height,
    );
    let clear = Rect::from_xywh(install.x() - 8.0 - clear_w, install.y(), clear_w, height);
    (install, clear)
}

fn paint_checkbox(ctx: &mut PaintCtx, rect: Rect, checked: bool) {
    let colors = ctx.theme.colors;
    let radius = 5.0;
    if checked {
        ctx.scene.fill_rounded_rect(rect, radius, colors.accent);
        paint_icon_themed(
            ctx,
            IconName::Check,
            rect.deflate(Insets::splat(4.0)),
            Color::WHITE,
            IconTheme::Monochrome,
        );
    } else {
        ctx.scene
            .stroke_rounded_rect(rect, radius, 1.5, colors.border);
    }
}

/// Pasek na dole listy: liczba zaznaczonych i „Zainstaluj wszystkie”.
fn paint_selection_bar(app: &App, ctx: &mut PaintCtx, lay: &Layout) {
    let theme = *ctx.theme;
    let colors = theme.colors;
    let bar = lay.selection;
    let body = theme.typography.body;
    ctx.scene
        .fill_rounded_rect(bar, theme.radius.large, colors.card_bg);
    ctx.scene
        .fill_rounded_rect(bar, theme.radius.large, colors.accent.scale_alpha(0.10));
    ctx.scene.stroke_rounded_rect(
        bar,
        theme.radius.large,
        1.0,
        colors.accent.scale_alpha(0.45),
    );
    let count = app.selection.len();
    let label = app.tr_args("{n} selected", &[("n", &count.to_string())]);
    ctx.label_left(
        bar.x() + 16.0,
        bar.center().y,
        &label,
        body.size,
        weight::MEDIUM,
        theme.colors.text,
    );
    let (install, clear) = selection_buttons(app, bar, &theme, ctx.text);
    let mut primary = Button::new(install_all_label(app))
        .variant(ButtonVariant::Suggested)
        .enabled(app.working.is_none() && app.actionable_count() > 0);
    primary.set_hovered(app.hover_install_all);
    primary.paint(ctx, install);
    let mut secondary = Button::new(app.tr("Clear selection")).enabled(!app.selection.is_empty());
    secondary.set_hovered(app.hover_clear_selection);
    secondary.paint(ctx, clear);
}

/// Ikona przełącznika paska bocznego (◧ / ▭) — spójna z Luna Files.
/// Ikona odświeżania (okrągła strzałka) rysowana wektorowo.
fn menu_panel(
    app: &App,
    lay: &Layout,
    size: Size,
    theme: &Theme,
    text: &dyn TextLayout,
) -> Option<Rect> {
    if !app.menu_open {
        return None;
    }
    let width = app.menu.width(text, theme);
    Some(
        app.menu
            .place(lay.menu, width, Rect::from_size(size), theme),
    )
}

fn paint_status_line(app: &App, ctx: &mut PaintCtx, lay: &Layout) {
    let theme = *ctx.theme;
    let caption = theme.typography.caption;
    let busy = app.working.is_some() || app.is_loading();
    let mut x = lay.status.x();
    if busy {
        let mut spinner = Spinner::new();
        spinner.set_progress(app.spinner);
        spinner.paint(
            ctx,
            Rect::from_xywh(lay.status.x(), lay.status.center().y - 9.0, 18.0, 18.0),
        );
        x += 26.0;
    }

    let (message, color) = if let Some(working) = &app.working {
        (working.clone(), theme.colors.text)
    } else if app.is_loading() {
        (app.tr("Loading…"), theme.colors.dim_text)
    } else if let Some(warning) = &app.config.warning {
        (
            format!("{}: {warning}", app.tr("Configuration error")),
            theme.colors.warning,
        )
    } else if let Some(error) = app.error_text() {
        (
            format!("{}: {error}", app.tr("Source error")),
            theme.colors.warning,
        )
    } else {
        // Na stronie „Status” liczy się cały katalog, nie bieżący widok.
        let packages = if app.page == Page::Status {
            app.packages.len()
        } else {
            app.view.len()
        };
        (
            format!(
                "{}: {} · {}: {}",
                app.tr("Packages"),
                packages,
                app.tr("Sources"),
                app.repos.len()
            ),
            theme.colors.dim_text,
        )
    };
    let message = elide(
        ctx,
        &message,
        (lay.status.right() - x).max(40.0),
        caption.size,
        weight::NORMAL,
    );
    ctx.label_left(
        x,
        lay.status.center().y,
        &message,
        caption.size,
        weight::NORMAL,
        color,
    );
}

fn paint_status_view(app: &App, ctx: &mut PaintCtx, lay: &Layout) {
    let theme = *ctx.theme;
    let colors = theme.colors;
    let caption = theme.typography.caption;
    let body = theme.typography.body;
    let vp = lay.viewport;
    if vp.height() <= 0.0 || vp.width() <= 0.0 {
        return;
    }
    let header = theme.metrics.group.header;
    let gap = theme.metrics.group.gap;
    let mut y = vp.y();
    ctx.scene.push_clip(vp);

    // 1. Bieżąca operacja w tle.
    let operation = PreferencesGroup::new(app.tr("Background updates"));
    let card = Rect::from_xywh(
        vp.x(),
        y,
        vp.width(),
        operation.header_height(&theme) + 64.0,
    );
    let content = operation.paint(ctx, card);
    let cy = content.center().y;
    if let Some(working) = &app.working {
        let mut spinner = Spinner::new();
        spinner.set_progress(app.spinner);
        spinner.paint(
            ctx,
            Rect::from_xywh(content.x() + 18.0, cy - 9.0, 18.0, 18.0),
        );
        let label = elide(
            ctx,
            working,
            content.width() - 150.0,
            body.size,
            weight::MEDIUM,
        );
        ctx.label_left(
            content.x() + 44.0,
            cy,
            &label,
            body.size,
            weight::MEDIUM,
            colors.text,
        );
        if let Some(started) = app.op_started {
            ctx.label_right(
                content.right() - 16.0,
                cy,
                &format!("{} s", started.elapsed().as_secs()),
                caption.size,
                weight::NORMAL,
                colors.dim_text,
            );
        }
    } else if let Some(pid) = crate::oplog::running_pid() {
        let mut spinner = Spinner::new();
        spinner.set_progress(app.spinner);
        spinner.paint(
            ctx,
            Rect::from_xywh(content.x() + 18.0, cy - 9.0, 18.0, 18.0),
        );
        ctx.label_left(
            content.x() + 44.0,
            cy,
            &app.tr("Operation running in background"),
            body.size,
            weight::MEDIUM,
            colors.text,
        );
        ctx.label_right(
            content.right() - 16.0,
            cy,
            &format!("pid {pid}"),
            caption.size,
            weight::NORMAL,
            colors.dim_text,
        );
    } else {
        let icon_rect = Rect::from_xywh(content.x() + 16.0, cy - 11.0, 22.0, 22.0);
        paint_icon_themed(ctx, IconName::Check, icon_rect, colors.success, IconTheme::Monochrome);
        ctx.label_left(
            content.x() + 46.0,
            cy,
            &app.tr("No operation running"),
            body.size,
            weight::NORMAL,
            colors.dim_text,
        );
    }
    y = card.bottom() + gap;

    // 2. Źródła — wiersze w karcie z ikonami.
    let row_h = 44.0;
    let shown_repos = app.repos.len().min(5).max(1);
    let sources = PreferencesGroup::new(app.tr("Sources"));
    let card = Rect::from_xywh(
        vp.x(),
        y,
        vp.width(),
        sources.header_height(&theme) + 8.0 + shown_repos as f64 * row_h,
    );
    let content = sources.paint(ctx, card);
    if app.repos.is_empty() {
        ctx.label_left(
            content.x() + 16.0,
            content.y() + 8.0 + row_h / 2.0,
            &app.tr("No package manager detected"),
            body.size,
            weight::NORMAL,
            colors.dim_text,
        );
    }
    for (index, repo) in app.repos.iter().take(5).enumerate() {
        let row = Rect::from_xywh(
            content.x(),
            content.y() + 8.0 + index as f64 * row_h,
            content.width(),
            row_h,
        );
        if index > 0 {
            ctx.scene.fill_rect(
                Rect::from_xywh(row.x() + 52.0, row.y(), (row.width() - 64.0).max(0.0), 1.0),
                colors.border,
            );
        }
        let tile = Rect::from_xywh(row.x() + 14.0, row.center().y - 15.0, 30.0, 30.0);
        paint_icon_tile(ctx, tile, source_icon(repo.cfg.backend), colors.accent);
        let (detail, color) =
            if let Some(error) = repo.error.as_deref().or(repo.status_error.as_deref()) {
                (error.to_owned(), colors.error)
            } else if let Some(warning) = &repo.warning {
                (warning.clone(), colors.warning)
            } else if repo.catalog_loaded {
                (
                    format!("{} {}", repo.catalog_count, app.tr("packages")),
                    colors.dim_text,
                )
            } else {
                (app.tr("Waiting for data…"), colors.dim_text)
            };
        let detail_w = (row.width() * 0.45).clamp(60.0, (row.width() - 160.0).max(60.0));
        let detail = elide(
            ctx,
            &detail,
            detail_w.max(40.0),
            caption.size,
            weight::NORMAL,
        );
        ctx.label_right(
            row.right() - 16.0,
            row.center().y,
            &detail,
            caption.size,
            weight::NORMAL,
            color,
        );
        let name_w = (row.right() - 16.0 - detail_w - 10.0 - (row.x() + 52.0)).max(40.0);
        let name = elide(ctx, &repo.cfg.name, name_w, body.size, weight::MEDIUM);
        ctx.label_left(
            row.x() + 52.0,
            row.center().y,
            &name,
            body.size,
            weight::MEDIUM,
            colors.text,
        );
    }
    y = card.bottom() + gap;

    // 3. Ostatnie operacje.
    let records: Vec<&OpRecord> = app.op_history.iter().rev().take(4).collect();
    let op_row_h = 40.0;
    let shown_ops = records.len().max(1);
    let operations = PreferencesGroup::new(app.tr("Recent operations"));
    let card = Rect::from_xywh(
        vp.x(),
        y,
        vp.width(),
        operations.header_height(&theme) + 8.0 + shown_ops as f64 * op_row_h,
    );
    let content = operations.paint(ctx, card);
    if records.is_empty() {
        ctx.label_left(
            content.x() + 16.0,
            content.y() + 8.0 + op_row_h / 2.0,
            &app.tr("No operations yet"),
            body.size,
            weight::NORMAL,
            colors.dim_text,
        );
    }
    for (index, record) in records.iter().enumerate() {
        let row = Rect::from_xywh(
            content.x(),
            content.y() + 8.0 + index as f64 * op_row_h,
            content.width(),
            op_row_h,
        );
        if index > 0 {
            ctx.scene.fill_rect(
                Rect::from_xywh(row.x() + 48.0, row.y(), (row.width() - 60.0).max(0.0), 1.0),
                colors.border,
            );
        }
        let (icon, color) = if record.success {
            (IconName::Check, colors.success)
        } else {
            (IconName::Close, colors.error)
        };
        let badge = Rect::from_xywh(row.x() + 14.0, row.center().y - 13.0, 26.0, 26.0);
        ctx.scene
            .fill_rounded_rect(badge, theme.radius.pill, color.scale_alpha(0.14));
        paint_icon_themed(
            ctx,
            icon,
            badge.deflate(Insets::splat(6.0)),
            color,
            IconTheme::Monochrome,
        );
        let line = operation_line(app, record);
        let line = elide(
            ctx,
            &line,
            (row.width() - 150.0).max(40.0),
            body.size,
            weight::NORMAL,
        );
        ctx.label_left(
            row.x() + 50.0,
            row.center().y,
            &line,
            body.size,
            weight::NORMAL,
            colors.text,
        );
        ctx.label_right(
            row.right() - 16.0,
            row.center().y,
            &age_label(record.finished),
            caption.size,
            weight::NORMAL,
            colors.dim_text,
        );
    }
    y = card.bottom() + gap;

    // 4. Dziennik operacji (na żywo) — wypełnia pozostałe miejsce.
    if y + header + 48.0 < vp.bottom() {
        let log = PreferencesGroup::new(app.tr("Operation log"));
        let card = Rect::from_xywh(vp.x(), y, vp.width(), (vp.bottom() - y).max(0.0));
        let content = log.paint(ctx, card);
        let log_area = content.deflate(Insets::symmetric(12.0, 10.0));
        if log_area.height() > 20.0 && log_area.width() > 20.0 {
            let inset = if libluna_widgets::glass::enabled(&theme) {
                colors.view_bg
            } else {
                colors.window_bg
            };
            ctx.scene
                .fill_rounded_rect(log_area, theme.radius.medium, inset);
            ctx.scene
                .stroke_rounded_rect(log_area, theme.radius.medium, 1.0, colors.border);
            if app.op_log.is_empty() {
                ctx.label_left(
                    log_area.x() + 12.0,
                    log_area.y() + 24.0,
                    &app.tr("No log yet"),
                    caption.size,
                    weight::NORMAL,
                    colors.dim_text,
                );
            } else {
                let line_h = caption.line_height;
                let max_lines = ((log_area.height() - 16.0) / line_h).floor().max(1.0) as usize;
                let start = app.op_log.len().saturating_sub(max_lines);
                for (index, line) in app.op_log[start..].iter().enumerate() {
                    let text = elide(
                        ctx,
                        line,
                        (log_area.width() - 24.0).max(40.0),
                        caption.size,
                        weight::NORMAL,
                    );
                    ctx.label_left(
                        log_area.x() + 12.0,
                        log_area.y() + 12.0 + index as f64 * line_h + line_h / 2.0,
                        &text,
                        caption.size,
                        weight::NORMAL,
                        colors.dim_text,
                    );
                }
            }
        }
    }

    ctx.scene.pop_clip();
}

fn operation_line(app: &App, record: &OpRecord) -> String {
    let detail = record
        .detail
        .as_deref()
        .and_then(|detail| detail.lines().find(|line| !line.trim().is_empty()))
        .map(str::trim)
        .unwrap_or("");
    match record.kind {
        ActionKind::UpdateAll => {
            if record.success {
                app.tr("All updates installed")
            } else {
                format!("{}: {detail}", app.tr("Failed"))
            }
        }
        kind => {
            let verb = match kind {
                ActionKind::Install => app.tr("Installed"),
                ActionKind::Remove => app.tr("Removed"),
                ActionKind::Update => app.tr("Updated"),
                ActionKind::Rollback => app.tr("Restored"),
                ActionKind::UpdateAll => unreachable!(),
            };
            if record.success {
                format!("{verb}: {}", record.name)
            } else {
                format!("{}: {} — {detail}", app.tr("Failed"), record.name)
            }
        }
    }
}

fn age_label(finished: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(finished)
        .map(|age| age.as_secs())
        .unwrap_or(0);
    if secs < 60 {
        format!("{secs} s")
    } else if secs < 3600 {
        format!("{} min", secs / 60)
    } else if secs < 86_400 {
        format!("{} h", secs / 3600)
    } else {
        format!("{} d", secs / 86_400)
    }
}

fn paint_items(app: &App, ctx: &mut PaintCtx, lay: &Layout) {
    match app.view_mode {
        ViewMode::Grid => paint_grid(app, ctx, lay),
        ViewMode::List => paint_list(app, ctx, lay),
    }
}

fn paint_grid(app: &App, ctx: &mut PaintCtx, lay: &Layout) {
    let theme = *ctx.theme;
    let cols = item_cols(app, lay.viewport.width());
    let row_h = item_height(app) + item_gap(app);
    let content_height = items_content_height(app, app.view.len(), lay);
    let mut scroll = app.scroll;
    scroll.set_content_height(content_height);
    let offset = scroll.offset().min(scroll.max_offset(lay.viewport));
    let rows = app.view.len().div_ceil(cols);
    let first_row = (offset / row_h).floor() as usize;
    let last_row = (((offset + lay.viewport.height()) / row_h).ceil() as usize + 1).min(rows);

    ctx.scene.push_clip(lay.viewport);
    for row in first_row..last_row {
        for col in 0..cols {
            let view_index = row * cols + col;
            if view_index >= app.view.len() {
                break;
            }
            let Some(&package_index) = app.view.get(view_index) else {
                continue;
            };
            let package = &app.packages[package_index];
            let card = item_rect(app, lay, view_index, offset);
            paint_card(app, ctx, card, package, view_index, theme);
        }
    }
    ctx.scene.pop_clip();
    scroll.paint_scrollbar(
        ctx,
        edge_scrollbar_viewport(lay.viewport, lay.content, &theme),
    );
}

fn paint_list(app: &App, ctx: &mut PaintCtx, lay: &Layout) {
    let theme = *ctx.theme;
    let row_h = item_height(app) + item_gap(app);
    let content_height = items_content_height(app, app.view.len(), lay);
    let mut scroll = app.scroll;
    scroll.set_content_height(content_height);
    let offset = scroll.offset().min(scroll.max_offset(lay.viewport));
    let first = (offset / row_h).floor() as usize;
    let last = (((offset + lay.viewport.height()) / row_h).ceil() as usize + 1).min(app.view.len());

    ctx.scene.push_clip(lay.viewport);
    for view_index in first..last {
        let Some(&package_index) = app.view.get(view_index) else {
            continue;
        };
        let rect = item_rect(app, lay, view_index, offset);
        paint_list_row(
            app,
            ctx,
            rect,
            &app.packages[package_index],
            view_index,
            theme,
        );
    }
    ctx.scene.pop_clip();
    scroll.paint_scrollbar(
        ctx,
        edge_scrollbar_viewport(lay.viewport, lay.content, &theme),
    );
}

fn paint_list_row(
    app: &App,
    ctx: &mut PaintCtx,
    row: Rect,
    package: &Package,
    view_index: usize,
    theme: Theme,
) {
    let colors = theme.colors;
    let body = theme.typography.body;
    let caption = theme.typography.caption;
    let hovered = app.hover_card == Some(view_index);
    let selected = app.is_selected(package);
    paint_item_surface(ctx, row, theme.radius.large, hovered, selected, &theme);

    let text_x;
    if app.select_mode {
        let check = Rect::from_xywh(row.x() + 16.0, row.center().y - 11.0, 22.0, 22.0);
        paint_checkbox(ctx, check, selected);
        text_x = row.x() + 52.0;
    } else {
        let tile = Rect::from_xywh(row.x() + 14.0, row.center().y - 20.0, 40.0, 40.0);
        paint_icon_tile(ctx, tile, source_icon(package.backend), colors.accent);
        text_x = row.x() + 68.0;
    }

    let label = card_label(app, package);
    let action = list_action_rect(row, &theme, ctx.text, &label);
    let text_right = (action.x() - 12.0).max(text_x + 40.0);

    let name = elide(
        ctx,
        &package.name,
        text_right - text_x,
        body.size,
        weight::MEDIUM,
    );
    ctx.label_left(
        text_x,
        row.y() + 24.0,
        &name,
        body.size,
        weight::MEDIUM,
        colors.text,
    );

    let name_width = ctx.measure(&name, body.size, weight::MEDIUM);
    let description_x = text_x + name_width + 10.0;
    if description_x < text_right - 24.0 && !package.description.is_empty() {
        let description = elide(
            ctx,
            &package.description,
            text_right - description_x,
            caption.size,
            weight::NORMAL,
        );
        ctx.label_left(
            description_x,
            row.y() + 24.0,
            &description,
            caption.size,
            weight::NORMAL,
            colors.dim_text,
        );
    }

    // Drugi wiersz: pigułka stanu + źródło i wersja.
    let pill_color = package_state_color(package, &theme);
    let pill_w = paint_state_pill(
        ctx,
        text_x,
        row.y() + 49.0,
        (text_right - text_x).max(0.0),
        &state_badge(app, package),
        pill_color,
    );
    let meta = package_meta_line(app, package);
    let meta_x = text_x + pill_w + 10.0;
    if meta_x < text_right - 10.0 {
        let meta = elide(
            ctx,
            &meta,
            text_right - meta_x,
            caption.size,
            weight::NORMAL,
        );
        ctx.label_left(
            meta_x,
            row.y() + 49.0,
            &meta,
            caption.size,
            weight::NORMAL,
            colors.dim_text,
        );
    }

    let mut button = Button::new(label)
        .variant(card_variant(package))
        .enabled(app.working.is_none());
    button.set_hovered(hovered && app.hover_action);
    button.paint(ctx, action);
}

/// Linia meta pakietu: źródło · wersja · autor · licencja.
fn package_meta_line(app: &App, package: &Package) -> String {
    let mut meta = if package.version.is_empty() {
        app.repo_name(&package.source).to_owned()
    } else {
        format!("{} · {}", app.repo_name(&package.source), package.version)
    };
    if let Some(author) = package
        .author
        .as_deref()
        .filter(|author| !author.trim().is_empty())
    {
        meta.push_str(" · ");
        meta.push_str(&app.tr_args("By {author}", &[("author", author)]));
    }
    if let Some(license) = package
        .license
        .as_deref()
        .filter(|license| !license.trim().is_empty())
    {
        meta.push_str(" · ");
        meta.push_str(license);
    }
    meta
}

/// Krótki opis stanu pakietu do pigułki („Dostępny”, „Zainstalowane”, „Aktualizacja”).
fn state_badge(app: &App, package: &Package) -> String {
    if package.has_update() {
        app.tr("Update pending")
    } else if package.is_installed() {
        app.tr("Installed")
    } else {
        app.tr("Available")
    }
}

fn package_state_color(package: &Package, theme: &Theme) -> Color {
    if package.has_update() {
        theme.colors.warning
    } else if package.is_installed() {
        theme.colors.success
    } else {
        theme.colors.dim_text
    }
}

fn state_pill_width(ctx: &PaintCtx, label: &str) -> f64 {
    let caption = ctx.theme.typography.caption;
    let pad = 8.0;
    let dot = 6.0;
    let gap = 5.0;
    pad * 2.0 + dot + gap + ctx.measure(label, caption.size, weight::MEDIUM)
}

/// Pigułka stanu (kropka + etykieta na delikatnym tle koloru stanu).
fn paint_state_pill(
    ctx: &mut PaintCtx,
    x: f64,
    cy: f64,
    max_w: f64,
    label: &str,
    color: Color,
) -> f64 {
    let theme = *ctx.theme;
    let caption = theme.typography.caption;
    let height = 22.0;
    let pad = 8.0;
    let dot = 6.0;
    let gap = 5.0;
    let full = state_pill_width(ctx, label);
    let width = full.min(max_w.max(0.0));
    if width <= 0.0 {
        return 0.0;
    }
    let rect = Rect::from_xywh(x, cy - height / 2.0, width, height);
    ctx.scene
        .fill_rounded_rect(rect, theme.radius.pill, color.scale_alpha(0.14));
    let dot_x = rect.x() + pad;
    if width >= pad * 2.0 + dot {
        ctx.scene.fill_rounded_rect(
            Rect::from_xywh(dot_x, cy - dot / 2.0, dot, dot),
            dot / 2.0,
            color,
        );
    }
    let text_x = dot_x + dot + gap;
    let avail = (rect.right() - pad - text_x).max(0.0);
    if avail > 4.0 {
        let label = elide(ctx, label, avail, caption.size, weight::MEDIUM);
        ctx.label_left(text_x, cy, &label, caption.size, weight::MEDIUM, color);
    }
    width
}

fn paint_card(
    app: &App,
    ctx: &mut PaintCtx,
    card: Rect,
    package: &Package,
    view_index: usize,
    theme: Theme,
) {
    let colors = theme.colors;
    let heading = theme.typography.heading;
    let caption = theme.typography.caption;
    let hovered = app.hover_card == Some(view_index);
    let selected = app.is_selected(package);
    paint_item_surface(ctx, card, theme.radius.large, hovered, selected, &theme);

    // Ikona źródła w miękkim kafelku.
    let tile = Rect::from_xywh(card.x() + 16.0, card.y() + 16.0, 44.0, 44.0);
    paint_icon_tile(ctx, tile, source_icon(package.backend), colors.accent);

    let text_x = card.x() + 72.0;
    let text_w =
        (card.right() - 16.0 - text_x - if app.select_mode { 26.0 } else { 0.0 }).max(40.0);
    let name = elide(ctx, &package.name, text_w, heading.size, weight::MEDIUM);
    ctx.label_left(
        text_x,
        card.y() + 27.0,
        &name,
        heading.size,
        weight::MEDIUM,
        colors.text,
    );

    let meta = package_meta_line(app, package);
    let meta = elide(ctx, &meta, text_w, caption.size, weight::NORMAL);
    ctx.label_left(
        text_x,
        card.y() + 49.0,
        &meta,
        caption.size,
        weight::NORMAL,
        colors.dim_text,
    );

    let description = if package.description.is_empty() {
        app.tr("No description")
    } else {
        package.description.clone()
    };
    let desc_rect = Rect::from_xywh(
        card.x() + 16.0,
        card.y() + 68.0,
        (card.width() - 32.0).max(40.0),
        32.0,
    );
    ctx.paragraph(
        desc_rect,
        &description,
        caption.size,
        caption.line_height,
        weight::NORMAL,
        colors.dim_text,
        2,
    );

    // Dolny wiersz: pigułka stanu po lewej, akcja po prawej.
    let label = card_label(app, package);
    let action = card_action_rect(card, &theme, ctx.text, &label);
    let pill_x = card.x() + 16.0;
    let pill_max = (action.x() - 10.0 - pill_x).max(0.0);
    paint_state_pill(
        ctx,
        pill_x,
        action.center().y,
        pill_max,
        &state_badge(app, package),
        package_state_color(package, &theme),
    );

    let mut button = Button::new(label)
        .variant(card_variant(package))
        .enabled(app.working.is_none());
    button.set_hovered(hovered && app.hover_action);
    button.paint(ctx, action);

    if app.select_mode {
        let check = Rect::from_xywh(card.right() - 16.0 - 22.0, card.y() + 16.0, 22.0, 22.0);
        paint_checkbox(ctx, check, selected);
    }
}

fn paint_details(app: &App, ctx: &mut PaintCtx, size: Size) {
    let Some(package) = app.selected_package() else {
        return;
    };
    let theme = *ctx.theme;
    let colors = theme.colors;
    let body = theme.typography.body;
    let caption = theme.typography.caption;
    let content = app.sheet.content_rect(size, &theme);
    let card = content.deflate(Insets::splat(10.0));
    let inner = card.deflate(Insets::symmetric(24.0, 12.0));
    ctx.scene.push_clip(card);

    let tile = Rect::from_xywh(inner.x(), inner.y(), 48.0, 48.0);
    paint_icon_tile(ctx, tile, source_icon(package.backend), colors.accent);

    let info_x = inner.x() + 62.0;
    let pill_label = state_badge(app, package);
    let pill_w = state_pill_width(ctx, &pill_label);
    let pill_x = (inner.right() - pill_w).max(info_x + 40.0);
    paint_state_pill(
        ctx,
        pill_x,
        inner.y() + 14.0,
        pill_w + 1.0,
        &pill_label,
        package_state_color(package, &theme),
    );
    let info_w = (pill_x - 10.0 - info_x).max(60.0);
    let source = format!(
        "{} · {}",
        app.repo_name(&package.source),
        package.backend.as_str()
    );
    let source = elide(ctx, &source, info_w, caption.size, weight::NORMAL);
    ctx.label_left(
        info_x,
        inner.y() + 16.0,
        &source,
        caption.size,
        weight::NORMAL,
        colors.dim_text,
    );
    let id = elide(ctx, &package.id, info_w, caption.size, weight::NORMAL);
    ctx.label_left(
        info_x,
        inner.y() + 36.0,
        &id,
        caption.size,
        weight::NORMAL,
        colors.dim_text,
    );

    let description = if package.description.is_empty() {
        app.tr("No description")
    } else {
        package.description.clone()
    };
    let desc_rect = Rect::from_xywh(
        inner.x(),
        inner.y() + 62.0,
        inner.width(),
        body.line_height * 2.0,
    );
    ctx.paragraph(
        desc_rect,
        &description,
        body.size,
        body.line_height,
        weight::NORMAL,
        colors.text,
        2,
    );

    let mut rows: Vec<(String, String)> = Vec::new();
    let mut version = package.version.clone();
    if let Some(update) = &package.update_version {
        version = if package.installed_version.is_some() {
            format!(
                "{} → {}",
                package.installed_version.as_deref().unwrap_or(""),
                update
            )
        } else {
            update.clone()
        };
    }
    rows.push((app.tr("Version"), version));
    if let Some(installed) = &package.installed_version {
        rows.push((app.tr("Installed version"), installed.clone()));
    }
    if let Some(update) = &package.update_version {
        rows.push((app.tr("Update available"), update.clone()));
    }
    if let Some(author) = package
        .author
        .as_deref()
        .filter(|author| !author.trim().is_empty())
    {
        rows.push((app.tr("Author"), author.to_owned()));
    }
    if let Some(license) = package
        .license
        .as_deref()
        .filter(|license| !license.trim().is_empty())
    {
        rows.push((app.tr("License"), license.to_owned()));
    }
    if let Some(category) = package
        .category
        .as_deref()
        .filter(|category| !category.trim().is_empty())
    {
        rows.push((app.tr("Category"), category.to_owned()));
    }
    if let Some(homepage) = package
        .homepage
        .as_deref()
        .filter(|homepage| !homepage.trim().is_empty())
    {
        rows.push((app.tr("Homepage"), homepage.to_owned()));
    }
    rows.push((app.tr("Source"), app.repo_name(&package.source).to_owned()));

    let footer_top = content.bottom() - 24.0 - theme.metrics.button.height.max(34.0);
    let mut y = desc_rect.bottom() + 8.0;
    let row_h = 28.0;
    let box_h = (rows.len() as f64 * row_h + 8.0).min((footer_top - 10.0 - y).max(0.0));
    if box_h >= 24.0 {
        let meta_rect = Rect::from_xywh(inner.x(), y, inner.width(), box_h);
        let inset = if libluna_widgets::glass::enabled(&theme) {
            colors.view_bg
        } else {
            colors.window_bg
        };
        ctx.scene
            .fill_rounded_rect(meta_rect, theme.radius.medium, inset);
        ctx.scene
            .stroke_rounded_rect(meta_rect, theme.radius.medium, 1.0, colors.border);
        let visible = ((box_h - 8.0) / row_h).floor().max(1.0) as usize;
        for (index, (label, value)) in rows.iter().take(visible).enumerate() {
            let row_cy = meta_rect.y() + 4.0 + row_h * (index as f64 + 0.5);
            if index > 0 {
                ctx.scene.fill_rect(
                    Rect::from_xywh(
                        meta_rect.x() + 12.0,
                        meta_rect.y() + 4.0 + row_h * index as f64,
                        (meta_rect.width() - 24.0).max(0.0),
                        1.0,
                    ),
                    colors.border,
                );
            }
            ctx.label_left(
                meta_rect.x() + 14.0,
                row_cy,
                label,
                caption.size,
                weight::NORMAL,
                colors.dim_text,
            );
            let value_w = (meta_rect.width() - 28.0 - 170.0).max(40.0);
            let value = elide(ctx, value, value_w, body.size, weight::NORMAL);
            ctx.label_right(
                meta_rect.right() - 14.0,
                row_cy,
                &value,
                body.size,
                weight::NORMAL,
                colors.text,
            );
        }
        y = meta_rect.bottom();
    }
    let _ = y;

    if let Some((primary, secondary)) = detail_button_rects(app, size, &theme, ctx.text) {
        let left = secondary.map_or(primary.x(), |rect| rect.x());
        if app.confirm_remove {
            let warning = elide(
                ctx,
                &app.tr("Remove this package?"),
                (left - inner.x() - 12.0).max(40.0),
                body.size,
                weight::MEDIUM,
            );
            ctx.label_left(
                inner.x(),
                primary.center().y,
                &warning,
                body.size,
                weight::MEDIUM,
                colors.error,
            );
        } else if app.action_requires_admin() {
            // Wolne miejsce po lewej stronie przycisków — informacja, że polkit
            // poprosi o hasło.
            let hint = elide(
                ctx,
                &app.tr("Requires administrator approval (polkit)"),
                (left - inner.x() - 12.0).max(40.0),
                caption.size,
                weight::NORMAL,
            );
            ctx.label_left(
                inner.x(),
                primary.center().y,
                &hint,
                caption.size,
                weight::NORMAL,
                colors.dim_text,
            );
        }
        let (primary_label, secondary_label) = detail_labels(app);
        let mut button = Button::new(primary_label.clone())
            .variant(if primary_label == app.tr("Remove") {
                ButtonVariant::Destructive
            } else {
                ButtonVariant::Suggested
            })
            .enabled(app.working.is_none());
        button.set_hovered(app.pointer.is_some_and(|p| primary.contains(p)));
        button.paint(ctx, primary);
        if let (Some(rect), Some(label)) = (secondary, secondary_label) {
            let mut sec = Button::new(label)
                .variant(ButtonVariant::Default)
                .enabled(app.working.is_none());
            sec.set_hovered(app.pointer.is_some_and(|p| rect.contains(p)));
            sec.paint(ctx, rect);
        }
    }

    ctx.scene.pop_clip();
}

fn detail_labels(app: &App) -> (String, Option<String>) {
    if app.confirm_remove {
        return (app.tr("Remove"), Some(app.tr("Cancel")));
    }
    let Some(package) = app.selected_package() else {
        return (app.tr("Close"), None);
    };
    if package.is_installed() && package.has_update() {
        (app.tr("Update"), Some(app.tr("Remove")))
    } else if package.is_installed() {
        (app.tr("Remove"), None)
    } else {
        (app.tr("Install"), None)
    }
}

fn detail_button_rects(
    app: &App,
    size: Size,
    theme: &Theme,
    text: &dyn TextLayout,
) -> Option<(Rect, Option<Rect>)> {
    app.selected_package()?;
    let content = app
        .sheet
        .content_rect(size, theme)
        .deflate(Insets::splat(10.0));
    let pad = 24.0;
    let gap = 10.0;
    let height = theme.metrics.button.height.max(34.0);
    let y = content.bottom() - pad - height;
    let (primary_label, secondary_label) = detail_labels(app);
    let primary_width = Button::new(&primary_label).width(text, theme).max(96.0);
    let primary = Rect::from_xywh(
        content.right() - pad - primary_width,
        y,
        primary_width,
        height,
    );
    let secondary = secondary_label.map(|label| {
        let width = Button::new(&label).width(text, theme).max(96.0);
        Rect::from_xywh(primary.x() - gap - width, y, width, height)
    });
    Some((primary, secondary))
}

pub fn handle_events(
    app: &mut App,
    events: &[Event],
    size: Size,
    theme: &Theme,
    text: &dyn TextLayout,
) {
    let lay = layout_for(
        size,
        theme,
        app.sidebar_visible,
        app.select_mode,
        show_category_chips(app),
    );
    let scroll_vp = edge_scrollbar_viewport(lay.viewport, lay.content, theme);
    app.scroll
        .configure(scroll_vp, items_content_height(app, app.view.len(), &lay));

    // Modalne okna informacyjne (O aplikacji, Konfiguracja, potwierdzenie
    // aktualizacji) oraz okno hasła administratora pochłaniają całe wejście.
    if app.auth.is_some() {
        handle_auth_events(app, events, size, theme, text);
        return;
    }
    if app.about.is_some()
        || app.config_info.is_some()
        || app.confirm_update_all.is_some()
        || app.rollback.is_some()
        || app.info.is_some()
    {
        handle_info_dialog_events(app, events, size, theme, text);
        return;
    }

    for event in events {
        match event {
            Event::PointerMotion { position, .. } => {
                app.pointer = Some(*position);
                app.scroll
                    .set_hovered(scrollbar_hover_at(scroll_vp, *position, theme));
                // Przeciągnięcie rozpoczęte w polu wyszukiwania przesuwa okno.
                if app.search.take_window_drag(*position, 5.0) {
                    app.pending.begin_move = true;
                }
                if matches!(app.scroll.handle_pointer(event, theme), ScrollDrag::Moved) {
                    continue;
                }
                app.hover_control = HeaderBar::new()
                    .controls(ControlsSide::Right)
                    .control_at(lay.header, theme, *position);
                app.nav.hover_at(lay.nav, Some(*position), theme);
                app.hover_refresh = lay.refresh.contains(*position);
                app.hover_search = lay.search_toggle.contains(*position);
                app.hover_select = lay.select.contains(*position);
                app.hover_install_all = false;
                app.hover_clear_selection = false;
                if app.select_mode && lay.selection.contains(*position) {
                    let (install, clear) = selection_buttons(app, lay.selection, theme, text);
                    app.hover_install_all = install.contains(*position);
                    app.hover_clear_selection = clear.contains(*position);
                }
                app.hover_sidebar = lay.sidebar_toggle.contains(*position);
                app.hover_back = lay.back.contains(*position);
                app.hover_forward = lay.forward.contains(*position);
                app.hover_view = lay.view.contains(*position);
                app.hover_menu = lay.menu.contains(*position);
                app.hover_update_all = app.page == Page::Updates
                    && app.update_count() > 0
                    && lay.update_all.contains(*position);
                app.search
                    .set_hover_clear(app.search.clear_at(lay.search, theme, *position));
                if let Some(panel) = menu_panel(app, &lay, size, theme, text) {
                    app.menu.hover_at(panel, Some(*position), theme);
                }
                let hover = if app.menu_open {
                    None
                } else {
                    item_at(app, &lay, *position)
                };
                let hover_action = hover
                    .and_then(|index| {
                        let package = app.view.get(index).map(|i| &app.packages[*i])?;
                        let label = card_label(app, package);
                        let card = item_rect(app, &lay, index, app.scroll.offset());
                        Some(item_action_rect(app, card, theme, text, &label).contains(*position))
                    })
                    .unwrap_or(false);
                app.hover_card = hover;
                app.hover_action = hover_action;
            }
            Event::PointerLeave => {
                app.pointer = None;
                app.scroll.set_hovered(false);
                app.hover_control = None;
                app.hover_card = None;
                app.hover_action = false;
                app.hover_refresh = false;
                app.hover_search = false;
                app.hover_select = false;
                app.hover_install_all = false;
                app.hover_clear_selection = false;
                app.hover_sidebar = false;
                app.hover_back = false;
                app.hover_forward = false;
                app.hover_view = false;
                app.hover_menu = false;
                app.hover_update_all = false;
                app.nav.hover_at(lay.nav, None, theme);
                app.menu.hover_at(Rect::ZERO, None, theme);
                app.search.set_hover_clear(false);
            }
            Event::PointerButton(button) if button.state == ButtonState::Pressed => {
                app.search.cancel_drag();
                match button.button {
                    PointerButton::Left => {
                        if !matches!(
                            app.scroll.handle_pointer(event, theme),
                            ScrollDrag::Captured
                        ) {
                            handle_click(app, &lay, size, theme, text, button.position);
                        }
                    }
                    PointerButton::Back => app.go_back(),
                    PointerButton::Forward => app.go_forward(),
                    _ => {}
                }
            }
            Event::PointerButton(button) if button.state == ButtonState::Released => {
                app.search.cancel_drag();
                app.scroll.handle_pointer(event, theme);
            }
            Event::Scroll(scroll)
                if scroll_vp.contains(scroll.position) && !app.sheet.is_open() =>
            {
                app.scroll.handle_wheel_smooth(event, theme.reduce_motion);
            }
            Event::ScrollStop { position, .. }
                if scroll_vp.contains(*position) && !app.sheet.is_open() =>
            {
                app.scroll.handle_wheel_smooth(event, theme.reduce_motion);
            }
            Event::Key(key) if key.state == ButtonState::Pressed => {
                handle_key(app, key, &lay, theme);
            }
            Event::Paste(pasted) => {
                if !app.sheet.is_open() && !app.menu_open && app.search.is_focused() {
                    app.search.insert_str(pasted);
                    app.on_query_changed();
                }
            }
            Event::Text(inserted)
                if !app.sheet.is_open() && !app.menu_open && app.search.is_focused() =>
            {
                app.search_active = true;
                app.search.insert_str(inserted);
                app.on_query_changed();
            }
            _ => {}
        }
    }
}

fn dialog_dismiss(
    dialog: &AlertDialog,
    size: Size,
    theme: &Theme,
    text: &dyn TextLayout,
    point: Point,
) -> bool {
    let rects = dialog.rects(size, theme, text);
    !rects.dialog.panel.contains(point) || rects.dialog.close.contains(point)
}

fn handle_info_dialog_events(
    app: &mut App,
    events: &[Event],
    size: Size,
    theme: &Theme,
    text: &dyn TextLayout,
) {
    for event in events {
        match event {
            Event::PointerButton(pe)
                if pe.button == PointerButton::Left && pe.state == ButtonState::Pressed =>
            {
                if app.confirm_update_all.is_some() {
                    let (action, dismiss) = {
                        let dialog = app.confirm_update_all.as_ref().unwrap();
                        (
                            dialog.action_at(size, theme, text, pe.position),
                            dialog_dismiss(dialog, size, theme, text, pe.position),
                        )
                    };
                    match action {
                        Some(0) => app.answer_update_all(true),
                        Some(_) => app.answer_update_all(false),
                        None if dismiss => app.answer_update_all(false),
                        None => {}
                    }
                } else if app.config_info.is_some() {
                    let (action, dismiss) = {
                        let dialog = app.config_info.as_ref().unwrap();
                        (
                            dialog.action_at(size, theme, text, pe.position),
                            dialog_dismiss(dialog, size, theme, text, pe.position),
                        )
                    };
                    match action {
                        Some(0) => {
                            app.config_info = None;
                            app.open_config_file();
                        }
                        Some(_) => app.config_info = None,
                        None if dismiss => app.config_info = None,
                        None => {}
                    }
                } else if let Some(about) = app.about.as_ref() {
                    let close = about.action_at(size, theme, text, pe.position).is_some()
                        || dialog_dismiss(about, size, theme, text, pe.position);
                    if close {
                        app.about = None;
                    }
                } else if app.rollback.is_some() {
                    let (action, dismiss) = {
                        let dialog = &app.rollback.as_ref().unwrap().dialog;
                        (
                            dialog.action_at(size, theme, text, pe.position),
                            dialog_dismiss(dialog, size, theme, text, pe.position),
                        )
                    };
                    match action {
                        Some(0) => app.answer_rollback(true),
                        Some(_) => app.answer_rollback(false),
                        None if dismiss => app.answer_rollback(false),
                        None => {}
                    }
                } else if let Some(dialog) = app.info.as_ref() {
                    let close = dialog.action_at(size, theme, text, pe.position).is_some()
                        || dialog_dismiss(dialog, size, theme, text, pe.position);
                    if close {
                        app.info = None;
                    }
                }
            }
            Event::Key(ke) if ke.state == ButtonState::Pressed && ke.keysym == 0xff1b => {
                app.about = None;
                app.config_info = None;
                app.info = None;
                app.answer_update_all(false);
                app.answer_rollback(false);
            }
            _ => {}
        }
    }
}

/// Geometria okna hasła administratora.
struct AuthLayout {
    card: Rect,
    title: Rect,
    subtitle: Rect,
    entry: Rect,
    error: Rect,
    submit: Rect,
    cancel: Rect,
}

fn auth_layout(size: Size, theme: &Theme) -> AuthLayout {
    let w = (size.width - 160.0).clamp(360.0, 560.0);
    let h = 244.0_f64.min(size.height - 80.0);
    let card = Rect::from_xywh((size.width - w) / 2.0, (size.height - h) / 2.0, w, h);
    let title = Rect::from_xywh(card.x() + 20.0, card.y() + 14.0, card.width() - 40.0, 28.0);
    let subtitle = Rect::from_xywh(
        card.x() + 20.0,
        title.bottom() + 2.0,
        card.width() - 40.0,
        20.0,
    );
    let entry = Rect::from_xywh(
        card.x() + 20.0,
        subtitle.bottom() + 12.0,
        card.width() - 40.0,
        36.0,
    );
    let error = Rect::from_xywh(
        card.x() + 20.0,
        entry.bottom() + 6.0,
        card.width() - 40.0,
        18.0,
    );
    let button_h = theme.metrics.button.height;
    let submit = Rect::from_xywh(
        card.right() - 20.0 - 120.0,
        card.bottom() - 16.0 - button_h,
        120.0,
        button_h,
    );
    let cancel = Rect::from_xywh(submit.x() - 8.0 - 96.0, submit.y(), 96.0, button_h);
    AuthLayout {
        card,
        title,
        subtitle,
        entry,
        error,
        submit,
        cancel,
    }
}

fn auth_insert(app: &mut App, text: &str) {
    let plain: String = text.chars().filter(|c| !c.is_control()).collect();
    if plain.is_empty() {
        return;
    }
    if let Some(prompt) = &mut app.auth {
        prompt.password.insert_str(&plain);
    }
}

fn handle_auth_events(
    app: &mut App,
    events: &[Event],
    size: Size,
    theme: &Theme,
    _text: &dyn TextLayout,
) {
    let lay = auth_layout(size, theme);
    for event in events {
        match event {
            Event::PointerMotion { position, .. } => {
                app.pointer = Some(*position);
                let peek = app
                    .auth
                    .as_mut()
                    .map(|prompt| prompt.password.peek_at(lay.entry, theme, *position))
                    .unwrap_or(false);
                if let Some(prompt) = &mut app.auth {
                    prompt.password.set_peek_hover(peek);
                }
            }
            Event::PointerLeave => app.pointer = None,
            Event::PointerButton(pe)
                if pe.button == PointerButton::Left && pe.state == ButtonState::Pressed =>
            {
                if lay.submit.contains(pe.position) {
                    app.submit_auth();
                } else if lay.cancel.contains(pe.position) || !lay.card.contains(pe.position) {
                    app.cancel_auth();
                } else if lay.entry.contains(pe.position) {
                    if let Some(prompt) = &mut app.auth {
                        prompt.password.set_focused(true);
                        if prompt.password.click_at(lay.entry, theme, pe.position) {
                            return;
                        }
                    }
                }
            }
            Event::Key(ke) if ke.state == ButtonState::Pressed => match ke.keysym {
                0xff1b => app.cancel_auth(),
                0xff0d | 0xff8d => app.submit_auth(),
                0xff08 => {
                    if let Some(prompt) = &mut app.auth {
                        prompt.password.backspace();
                    }
                }
                0xff51 if ke.modifiers.ctrl => {
                    if let Some(prompt) = &mut app.auth {
                        prompt.password.home();
                    }
                }
                0xff53 if ke.modifiers.ctrl => {
                    if let Some(prompt) = &mut app.auth {
                        prompt.password.end();
                    }
                }
                0x61 if ke.modifiers.ctrl => {
                    if let Some(prompt) = &mut app.auth {
                        prompt.password.select_all();
                    }
                }
                _ => {
                    if !ke.modifiers.ctrl {
                        if let Some(text) = &ke.text {
                            auth_insert(app, text);
                        }
                    }
                }
            },
            Event::Paste(text) => auth_insert(app, text),
            Event::Text(text) => auth_insert(app, text),
            _ => {}
        }
    }
}

fn paint_auth(app: &App, ctx: &mut PaintCtx, size: Size) {
    let Some(prompt) = &app.auth else {
        return;
    };
    let theme = *ctx.theme;
    let lay = auth_layout(size, &theme);
    ctx.scene
        .fill_rect(Rect::from_size(size), Color::rgba(0.0, 0.0, 0.0, 0.45));
    Surface::card().paint(ctx, lay.card);
    ctx.label_left(
        lay.title.x(),
        lay.title.center().y,
        &app.tr("Administrator password"),
        theme.typography.heading.size,
        weight::BOLD,
        theme.colors.text,
    );
    ctx.label_left(
        lay.subtitle.x(),
        lay.subtitle.center().y,
        &app.tr("Changing packages requires administrator approval"),
        theme.typography.caption.size,
        weight::NORMAL,
        theme.colors.dim_text,
    );
    let mut password = prompt.password.clone();
    password.set_focused(true);
    password.paint(ctx, lay.entry);
    if let Some(error) = &prompt.error {
        ctx.label_left(
            lay.error.x(),
            lay.error.center().y,
            error,
            theme.typography.caption.size,
            weight::NORMAL,
            theme.colors.warning,
        );
    }
    let label = match &prompt.pending {
        crate::app::PendingAuth::UpdateAll => app.tr("Update all"),
        crate::app::PendingAuth::Action { .. } => app.tr("Apply changes"),
        crate::app::PendingAuth::InstallMany(packages) => {
            app.tr_args("Install all ({n})", &[("n", &packages.len().to_string())])
        }
        crate::app::PendingAuth::Rollback { .. } => app.tr("Restore"),
    };
    let pointer = app.pointer;
    let mut submit = Button::new(label).variant(ButtonVariant::Suggested);
    submit.set_hovered(pointer.is_some_and(|p| lay.submit.contains(p)));
    submit.paint(ctx, lay.submit);
    let mut cancel = Button::new(app.tr("Cancel"));
    cancel.set_hovered(pointer.is_some_and(|p| lay.cancel.contains(p)));
    cancel.paint(ctx, lay.cancel);
}

fn handle_click(
    app: &mut App,
    lay: &Layout,
    size: Size,
    theme: &Theme,
    text: &dyn TextLayout,
    point: Point,
) {
    // Panel szczegółów jest modalny.
    if app.sheet.is_open() {
        if app.sheet.close_at(size, theme, point) || app.sheet.scrim_at(size, theme, point) {
            app.close_details();
        } else if let Some((primary, secondary)) = detail_button_rects(app, size, theme, text) {
            if primary.contains(point) {
                app.detail_primary();
            } else if secondary.is_some_and(|rect| rect.contains(point)) {
                app.detail_secondary();
            }
        }
        return;
    }

    // Klik poza polem wyszukiwania zdejmuje fokus — kursor i podświetlenie znikają.
    if !lay.search.contains(point) {
        app.search.set_focused(false);
    }

    // Toast tylko w swoim prostokącie.
    if app.toast.is_open() && app.toast.rect(size, theme, text).contains(point) {
        if app.toast.action_at(size, theme, text, point) {
            // Sklep nie używa akcji w toastach — samo zamknięcie.
            app.toast.set_open_animated(false);
            app.toast_until = None;
        } else if app.toast.dismiss_at(size, theme, text, point) {
            app.toast.set_open_animated(false);
            app.toast_until = None;
        }
        return;
    }

    // Menu ☰ jest nakładką: klik wewnątrz wybiera pozycję, klik poza zamyka.
    if app.menu_open {
        if let Some(panel) = menu_panel(app, lay, size, theme, text) {
            if panel.contains(point) {
                if let Some(index) = app.menu.click_at(panel, point, theme) {
                    app.menu_action(index);
                }
            }
        }
        app.menu_open = false;
        return;
    }

    let header = HeaderBar::new().controls(ControlsSide::Right);
    if let Some(control) = header.control_at(lay.header, theme, point) {
        match control {
            WindowControl::Minimize => app.pending.minimize = true,
            WindowControl::Maximize => app.pending.maximize = true,
            WindowControl::Close => app.pending.close = true,
        }
        return;
    }

    // Kontrolki treści headerbara (jak w Luna Files).
    if lay.sidebar_toggle.contains(point) {
        app.sidebar_visible = !app.sidebar_visible;
        return;
    }
    if lay.back.contains(point) {
        app.go_back();
        return;
    }
    if lay.forward.contains(point) {
        app.go_forward();
        return;
    }
    if lay.refresh.contains(point) {
        app.refresh_all();
        return;
    }
    if lay.select.contains(point) {
        app.toggle_select_mode();
        return;
    }
    if lay.view.contains(point) {
        app.toggle_view_mode();
        return;
    }
    if lay.menu.contains(point) {
        app.menu_open = true;
        app.menu.set_hovered(None);
        return;
    }
    if lay.search_toggle.contains(point) {
        app.search_active = !app.search_active;
        app.search.set_focused(app.search_active);
        if !app.search_active {
            app.search.clear();
            app.on_query_changed();
        }
        return;
    }
    if app.search_active && lay.search.contains(point) {
        app.search.set_focused(true);
        if app.search.clear_at(lay.search, theme, point) {
            app.search.clear();
            app.on_query_changed();
        } else {
            // Klik bez ruchu ustawia kursor; ruch powyżej progu przesuwa okno.
            app.search.begin_drag(point);
        }
        return;
    }

    if lay.header.contains(point) {
        app.pending.begin_move = true;
        return;
    }

    if lay.nav.contains(point) {
        if let Some(index) = app.nav.index_at(lay.nav, point, theme) {
            app.nav.set_selected(Some(index));
            if let Some(page) = app.nav_pages.get(index).cloned().flatten() {
                app.go_to(page);
            }
        }
        return;
    }

    if app.page == Page::Updates && app.update_count() > 0 && lay.update_all.contains(point) {
        app.update_all();
        return;
    }

    if app.select_mode && lay.selection.contains(point) {
        let (install, clear) = selection_buttons(app, lay.selection, theme, text);
        if install.contains(point) {
            app.install_selected();
        } else if clear.contains(point) {
            app.selection.clear();
        }
        return;
    }

    if !lay.chips.is_empty() && lay.chips.contains(point) {
        if let Some(category) = category_chip_at(app, &lay, theme, text, point) {
            app.set_plugin_category(category);
        }
        return;
    }

    if lay.viewport.contains(point) {
        if let Some(status) = app.status_page() {
            if status.action_at(lay.viewport, theme, point) {
                app.status_action();
            }
            return;
        }
        if let Some(view_index) = item_at(app, lay, point) {
            let Some(&package_index) = app.view.get(view_index) else {
                return;
            };
            let label = card_label(app, &app.packages[package_index]);
            let card = item_rect(app, lay, view_index, app.scroll.offset());
            if item_action_rect(app, card, theme, text, &label).contains(point) {
                app.card_action(view_index);
            } else if app.select_mode {
                app.toggle_selection(view_index);
            } else {
                let key = app.packages[package_index].key();
                app.open_details(&key);
            }
        }
    }
}

fn handle_key(app: &mut App, key: &KeyEvent, lay: &Layout, theme: &Theme) {
    if app.menu_open {
        if key.keysym == 0xff1b {
            app.menu_open = false;
        }
        return;
    }
    if app.sheet.is_open() {
        if key.keysym == 0xff1b {
            app.close_details();
        }
        return;
    }

    // Esc wychodzi z trybu zaznaczania (gdy nie piszemy w wyszukiwarce).
    if key.keysym == 0xff1b && app.select_mode && !app.search.is_focused() {
        app.toggle_select_mode();
        return;
    }

    if key.modifiers.alt {
        match key.keysym {
            0xff51 => {
                app.go_back();
                return;
            }
            0xff53 => {
                app.go_forward();
                return;
            }
            _ => {}
        }
    }

    if key.modifiers.ctrl {
        match key.keysym {
            0x62 => {
                app.sidebar_visible = !app.sidebar_visible;
                return;
            }
            0x66 => {
                app.search_active = true;
                app.search.set_focused(true);
                app.search.select_all();
                return;
            }
            0x72 => {
                app.refresh_all();
                return;
            }
            0x61 if app.select_mode && !app.search.is_focused() => {
                app.select_all_visible();
                return;
            }
            _ => {}
        }
    }

    // „/” jak w wielu menedżerach — od razu przechodzi do wyszukiwania.
    if key.keysym == 0x2f && !key.modifiers.ctrl && !key.modifiers.alt && !app.search.is_focused() {
        app.search_active = true;
        app.search.set_focused(true);
        app.search.select_all();
        return;
    }

    if app.search.is_focused() {
        if let Some(command) = clipboard_command(&mut app.search, key) {
            match command {
                TextClipboardCommand::Copy(Some(text)) | TextClipboardCommand::Cut(Some(text)) => {
                    app.clipboard_text = Some(text);
                }
                TextClipboardCommand::Copy(None) | TextClipboardCommand::Cut(None) => {}
                TextClipboardCommand::Paste => app.paste_requested = true,
            }
            app.on_query_changed();
            return;
        }
        match key.keysym {
            0xff1b => {
                if app.search.is_empty() {
                    app.search_active = false;
                    app.search.set_focused(false);
                } else {
                    app.search.clear();
                    app.on_query_changed();
                }
                return;
            }
            0xff0d => {
                // Enter zamyka edycję wyszukiwania (wyniki zostają).
                app.search.set_focused(false);
                return;
            }
            0xff08 => {
                app.search.backspace();
                app.on_query_changed();
                return;
            }
            0xffff => {
                app.search.delete_forward();
                app.on_query_changed();
                return;
            }
            0xff51 => {
                app.search.move_left();
                return;
            }
            0xff53 => {
                app.search.move_right();
                return;
            }
            0xff50 => {
                app.search.home();
                return;
            }
            0xff57 => {
                app.search.end();
                return;
            }
            0xff54 => {
                app.scroll
                    .on_scroll_smooth(SCROLL_STEP, lay.viewport, theme.reduce_motion);
                return;
            }
            0xff52 => {
                app.scroll
                    .on_scroll_smooth(-SCROLL_STEP, lay.viewport, theme.reduce_motion);
                return;
            }
            0xff56 => {
                app.scroll.on_scroll_smooth(
                    lay.viewport.height() * 0.8,
                    lay.viewport,
                    theme.reduce_motion,
                );
                return;
            }
            0xff55 => {
                app.scroll.on_scroll_smooth(
                    -lay.viewport.height() * 0.8,
                    lay.viewport,
                    theme.reduce_motion,
                );
                return;
            }
            0x61 if key.modifiers.ctrl => {
                app.search.select_all();
                return;
            }
            _ => {}
        }
        if !key.modifiers.ctrl && !key.modifiers.alt {
            if let Some(inserted) = &key.text {
                if !inserted.is_empty() && !inserted.chars().any(char::is_control) {
                    app.search.insert_str(inserted);
                    app.on_query_changed();
                }
            }
        }
        return;
    }

    match key.keysym {
        0xff54 => {
            app.scroll
                .on_scroll_smooth(SCROLL_STEP, lay.viewport, theme.reduce_motion);
        }
        0xff52 => {
            app.scroll
                .on_scroll_smooth(-SCROLL_STEP, lay.viewport, theme.reduce_motion);
        }
        0xff56 => {
            app.scroll.on_scroll_smooth(
                lay.viewport.height() * 0.8,
                lay.viewport,
                theme.reduce_motion,
            );
        }
        0xff55 => {
            app.scroll.on_scroll_smooth(
                -lay.viewport.height() * 0.8,
                lay.viewport,
                theme.reduce_motion,
            );
        }
        0xff1b => {}
        _ => {
            // Pisanie poza polem wyszukiwania od razu je aktywuje.
            if !key.modifiers.ctrl && !key.modifiers.alt {
                if let Some(inserted) = &key.text {
                    if !inserted.is_empty() && !inserted.chars().any(char::is_control) {
                        app.search_active = true;
                        app.search.set_focused(true);
                        app.search.insert_str(inserted);
                        app.on_query_changed();
                    }
                }
            }
        }
    }
}

fn elide(ctx: &PaintCtx, text: &str, max_width: f64, size: f64, weight: u16) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    let full = ctx.measure(text, size, weight);
    if full <= max_width {
        return text.to_owned();
    }
    let ellipsis = ctx.measure("…", size, weight);
    let budget = (max_width - ellipsis).max(0.0);
    if budget <= 0.0 {
        return "…".to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let approx = ((chars.len() as f64) * budget / full).floor() as usize;
    let mut keep = approx.min(chars.len());
    loop {
        let candidate: String = chars[..keep].iter().collect();
        if ctx.measure(&candidate, size, weight) <= budget || keep == 0 {
            let mut out = candidate;
            out.push('…');
            return out;
        }
        keep -= 1;
    }
}

#[allow(dead_code)]
fn wrap(
    ctx: &PaintCtx,
    text: &str,
    max_width: f64,
    size: f64,
    weight: u16,
    max_lines: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };
        if current.is_empty() || ctx.measure(&candidate, size, weight) <= max_width {
            current = if current.is_empty() {
                elide(ctx, &candidate, max_width, size, weight)
            } else {
                candidate
            };
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_owned();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            let more = format!("{last} …");
            *last = elide(ctx, &more, max_width, size, weight);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::config::{Commands, Enabled, Privilege, RepoConfig, StoreConfig};
    use crate::model::{BackendKind, RawPackage};
    use libluna_core::{Point, Size, Theme};
    use libluna_render::{Scene, TextEngine};

    fn theme() -> Theme {
        Theme::light()
    }

    fn test_app() -> App {
        let source = format!("ui-{}", std::process::id());
        let cfg = StoreConfig {
            refresh_minutes: 60,
            metadata_refresh_hours: 24,
            privilege: Privilege::None,
            featured: vec!["firefox".into()],
            repos: vec![RepoConfig {
                id: source.clone(),
                name: "Test".into(),
                backend: BackendKind::Pacman,
                enabled: Enabled::Yes,
                remote: None,
                installation: None,
                probe: None,
                overrides: Commands::default(),
            }],
            path: None,
            warning: None,
        };
        let mut app = App::from_config(cfg);
        app.raw.insert(
            source.clone(),
            vec![
                RawPackage {
                    id: "firefox".into(),
                    name: "Firefox".into(),
                    version: "130".into(),
                    description: "Web browser".into(),
                    remote: None,
                    category: None,

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
                RawPackage {
                    id: "gimp".into(),
                    name: "GIMP".into(),
                    version: "2.10".into(),
                    description: "Image editor".into(),
                    remote: None,
                    category: None,

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
            ],
        );
        app.installed.insert(source.clone(), Default::default());
        app.updates.insert(source.clone(), Default::default());
        app.rebuild_source_packages(&source);
        app.data_version += 1;
        app.dirty = true;
        app.rebuild_nav();
        app.sync_view();
        app
    }

    #[test]
    fn paint_handles_empty_and_populated_states() {
        let app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let mut scene = Scene::new();
        paint(&app, &mut scene, Size::new(1120.0, 760.0), &theme, &text);

        let mut empty = App::from_config(StoreConfig {
            refresh_minutes: 60,
            metadata_refresh_hours: 24,
            privilege: Privilege::None,
            featured: Vec::new(),
            repos: Vec::new(),
            path: None,
            warning: None,
        });
        empty.sync_view();
        paint(&empty, &mut scene, Size::new(800.0, 600.0), &theme, &text);
    }

    #[test]
    fn clicking_a_card_opens_details() {
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, true, false);
        let card = item_rect(&app, &lay, 0, 0.0);
        // Klik w lewą część karty (nie w przycisk akcji).
        let point = Point::new(card.x() + 20.0, card.y() + 20.0);
        handle_click(&mut app, &lay, size, &theme, &text, point);
        assert!(app.sheet.is_open());
        assert_eq!(
            app.selected_package().map(|package| package.id.as_str()),
            Some("firefox")
        );
    }

    #[test]
    fn clicking_a_card_shows_the_sheet_after_animation() {
        use libluna_core::{ButtonState, Event, PointerButton, PointerEvent};
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        let card = item_rect(&app, &lay, 0, 0.0);
        let point = Point::new(card.x() + 20.0, card.y() + 20.0);
        handle_events(
            &mut app,
            &[Event::PointerButton(PointerEvent {
                position: point,
                button: PointerButton::Left,
                state: ButtonState::Pressed,
                modifiers: Default::default(),
            })],
            size,
            &theme,
            &text,
        );
        assert!(app.sheet.is_open());
        for _ in 0..10 {
            app.tick(0.05);
        }
        assert!(
            app.sheet.progress() > 0.99,
            "panel szczegółów musi być w pełni wysunięty"
        );
    }

    #[test]
    fn dragging_the_search_field_moves_the_window() {
        use libluna_core::{ButtonState, Event, Modifiers, PointerButton, PointerEvent};
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        app.search_active = true;
        let start = lay.search.center();

        let press = Event::PointerButton(PointerEvent {
            position: start,
            button: PointerButton::Left,
            state: ButtonState::Pressed,
            modifiers: Modifiers::NONE,
        });
        handle_events(&mut app, &[press], size, &theme, &text);
        assert!(!app.pending.begin_move, "klik bez ruchu nie przesuwa okna");

        let drag = Event::PointerMotion {
            position: Point::new(start.x + 12.0, start.y),
            modifiers: Modifiers::NONE,
        };
        handle_events(&mut app, &[drag], size, &theme, &text);
        assert!(
            app.pending.begin_move,
            "przeciągnięcie z pola przesuwa okno"
        );
    }

    #[test]
    fn elide_and_wrap_are_safe_without_fonts() {
        let text = TextEngine::none();
        let theme = theme();
        let mut scene = Scene::new();
        let ctx = PaintCtx::new(&mut scene, &theme, &text);
        assert_eq!(elide(&ctx, "hello", 100.0, 14.0, weight::NORMAL), "hello");
        let lines = wrap(&ctx, "one two three", 100.0, 14.0, weight::NORMAL, 2);
        assert!(!lines.is_empty());
    }

    #[test]
    fn header_has_search_and_toggles_sidebar_and_menu() {
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        assert!(lay.search.bottom() <= lay.header.bottom());
        assert!(lay.search.width() > 200.0);
        // Kolejność jak w Plikach: pole, odświeżanie, zaznaczanie, lupa,
        // siatka/lista, menu.
        assert!(lay.search.right() <= lay.refresh.x());
        assert!(lay.refresh.right() <= lay.select.x());
        assert!(lay.select.right() <= lay.search_toggle.x());
        assert!(lay.search_toggle.right() <= lay.view.x());

        handle_click(
            &mut app,
            &lay,
            size,
            &theme,
            &text,
            lay.sidebar_toggle.center(),
        );
        assert!(!app.sidebar_visible);
        let hidden = layout(size, &theme, app.sidebar_visible, app.select_mode);
        assert_eq!(hidden.sidebar.width(), 0.0);
        assert_eq!(hidden.content.x(), 0.0);

        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        handle_click(&mut app, &lay, size, &theme, &text, lay.menu.center());
        assert!(app.menu_open);
        // Rysowanie menu nie może się wywrócić.
        let mut scene = Scene::new();
        paint(&app, &mut scene, size, &theme, &text);
        // Klik poza menu zamyka je i nie klika karty pod spodem.
        handle_click(
            &mut app,
            &lay,
            size,
            &theme,
            &text,
            Point::new(size.width - 3.0, size.height - 3.0),
        );
        assert!(!app.menu_open);
    }

    #[test]
    fn header_view_toggle_and_back_button_work() {
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);

        handle_click(&mut app, &lay, size, &theme, &text, lay.view.center());
        assert_eq!(app.view_mode, ViewMode::List);
        let mut scene = Scene::new();
        paint(&app, &mut scene, size, &theme, &text);
        handle_click(&mut app, &lay, size, &theme, &text, lay.view.center());
        assert_eq!(app.view_mode, ViewMode::Grid);

        app.go_to(Page::All);
        app.go_to(Page::Installed);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        handle_click(&mut app, &lay, size, &theme, &text, lay.back.center());
        assert_eq!(app.page, Page::All);
        handle_click(&mut app, &lay, size, &theme, &text, lay.forward.center());
        assert_eq!(app.page, Page::Installed);
    }

    #[test]
    fn clicking_header_search_focuses_it() {
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        handle_click(
            &mut app,
            &lay,
            size,
            &theme,
            &text,
            lay.search_toggle.center(),
        );
        assert!(app.search_active);
        assert!(app.search.is_focused());
    }

    #[test]
    fn clicking_elsewhere_hides_search_focus() {
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        app.search.set_focused(true);
        // Klik w pasek boczny (poza polem) zamyka edycję wyszukiwania.
        let nav = lay.nav;
        let point = Point::new(nav.x() + 10.0, nav.y() + 40.0);
        handle_click(&mut app, &lay, size, &theme, &text, point);
        assert!(!app.search.is_focused());
    }

    #[test]
    fn search_result_page_has_its_own_title() {
        let mut app = test_app();
        app.search.set_text("fire");
        app.on_query_changed();
        assert_eq!(page_title(&app), app.tr("Search results"));
        assert_eq!(app.view.len(), 1);
    }

    #[test]
    fn search_finds_packages_outside_the_current_page() {
        let mut app = test_app();
        // Na „Polecane” jest tylko Firefox; GIMP musi się znaleźć globalnie.
        assert_eq!(app.view.len(), 1);
        app.search.set_text("gimp");
        app.on_query_changed();
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "gimp");
    }

    #[test]
    fn details_sheet_is_painted_after_animation() {
        let mut app = test_app();
        let key = app.packages[0].key();
        app.open_details(&key);
        for _ in 0..10 {
            app.tick(0.05);
        }
        assert!(app.sheet.progress() > 0.99);
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let mut scene = Scene::new();
        paint(&app, &mut scene, size, &theme, &text);
        let mut renderer = libluna_render::SoftwareRenderer::new(1120, 760);
        renderer.draw(&scene, 1.0, theme.colors.window_bg);
        let px = |point: Point| {
            let x = point.x as usize;
            let y = point.y as usize;
            let i = (y * 1120 + x) * 4;
            renderer.data()[i..i + 4].to_vec()
        };
        let panel = app.sheet.content_rect(size, &theme);
        assert_ne!(
            px(panel.center()),
            px(Point::new(5.0, 5.0)),
            "panel szczegółów musi być widoczny po animacji"
        );
    }

    #[test]
    fn typing_in_search_filters_results() {
        use libluna_core::{ButtonState, KeyEvent};
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        handle_click(
            &mut app,
            &lay,
            size,
            &theme,
            &text,
            lay.search_toggle.center(),
        );
        assert!(app.search.is_focused());
        handle_key(
            &mut app,
            &KeyEvent {
                keysym: 0x67,
                keycode: 0,
                text: Some("gimp".to_owned()),
                state: ButtonState::Pressed,
                modifiers: Default::default(),
                repeat: false,
            },
            &lay,
            &theme,
        );
        assert_eq!(app.search.text(), "gimp");
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "gimp");
    }

    #[test]
    fn info_dialogs_close_with_escape() {
        use libluna_core::{ButtonState, KeyEvent};
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let escape = || {
            Event::Key(KeyEvent {
                keysym: 0xff1b,
                keycode: 0,
                text: None,
                state: ButtonState::Pressed,
                modifiers: Default::default(),
                repeat: false,
            })
        };

        app.about = Some(AlertDialog::new("About", "x").button("Done"));
        handle_events(&mut app, &[escape()], size, &theme, &text);
        assert!(app.about.is_none());

        app.config_info = Some(AlertDialog::new("Config", "x").button("Done"));
        handle_events(&mut app, &[escape()], size, &theme, &text);
        assert!(app.config_info.is_none());
    }

    #[test]
    fn update_confirmation_cancel_keeps_idle() {
        use libluna_core::{ButtonState, Event, PointerButton, PointerEvent};
        let mut app = test_app();
        app.confirm_update_all = Some(
            AlertDialog::new("Update all", "x")
                .button("Update all")
                .button("Cancel"),
        );
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let cancel = app
            .confirm_update_all
            .as_ref()
            .unwrap()
            .rects(size, &theme, &text)
            .buttons[1]
            .center();
        handle_events(
            &mut app,
            &[Event::PointerButton(PointerEvent {
                position: cancel,
                button: PointerButton::Left,
                state: ButtonState::Pressed,
                modifiers: Default::default(),
            })],
            size,
            &theme,
            &text,
        );
        assert!(app.confirm_update_all.is_none());
        assert!(app.working.is_none());
    }

    #[test]
    fn auth_prompt_is_a_modal_and_closes_with_escape() {
        use libluna_core::{ButtonState, KeyEvent};
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        app.auth = Some(crate::app::AuthPrompt::new(
            crate::app::PendingAuth::UpdateAll,
            None,
        ));

        // Modal rysuje się bez paniki, a wpisany tekst trafia do pola hasła.
        paint(&app, &mut Scene::new(), size, &theme, &text);
        handle_events(
            &mut app,
            &[Event::Text("secret".into())],
            size,
            &theme,
            &text,
        );
        assert_eq!(app.auth.as_ref().unwrap().password.text(), "secret");

        let escape = Event::Key(KeyEvent {
            keysym: 0xff1b,
            keycode: 0,
            text: None,
            state: ButtonState::Pressed,
            modifiers: Default::default(),
            repeat: false,
        });
        handle_events(&mut app, &[escape], size, &theme, &text);
        assert!(app.auth.is_none());
        assert!(app.working.is_none());
    }

    #[test]
    fn empty_password_keeps_the_prompt_open() {
        use libluna_core::{ButtonState, KeyEvent};
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        app.auth = Some(crate::app::AuthPrompt::new(
            crate::app::PendingAuth::UpdateAll,
            None,
        ));
        let enter = Event::Key(KeyEvent {
            keysym: 0xff0d,
            keycode: 0,
            text: None,
            state: ButtonState::Pressed,
            modifiers: Default::default(),
            repeat: false,
        });
        handle_events(&mut app, &[enter], size, &theme, &text);
        let prompt = app.auth.as_ref().expect("okno hasła zostaje otwarte");
        assert!(prompt.error.is_some());
        assert!(app.working.is_none());
    }

    #[test]
    fn selecting_cards_in_bulk_mode_toggles_instead_of_opening_details() {
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        app.toggle_select_mode();
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        // Pasek akcji zabiera miejsce na dole, zamiast zasłaniać karty.
        assert!(lay.viewport.bottom() <= lay.selection.y());
        paint(&app, &mut Scene::new(), size, &theme, &text);

        let card = item_rect(&app, &lay, 0, app.scroll.offset());
        handle_click(&mut app, &lay, size, &theme, &text, card.center());
        assert_eq!(app.selection.len(), 1);
        assert!(app.selected.is_none(), "szczegóły się nie otwierają");

        handle_click(&mut app, &lay, size, &theme, &text, card.center());
        assert!(app.selection.is_empty());
    }

    #[test]
    fn install_all_with_empty_selection_is_safe() {
        let mut app = test_app();
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        app.toggle_select_mode();
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        let (install, _) = selection_buttons(&app, lay.selection, &theme, &text);
        handle_click(&mut app, &lay, size, &theme, &text, install.center());
        assert!(
            app.working.is_none(),
            "puste zaznaczenie nie uruchamia zadania"
        );
    }

    #[test]
    fn status_page_paints_operations_card() {
        let mut app = test_app();
        app.go_to(Page::Status);
        app.op_log = vec!["$ pkexec pag upgrade -y".into(), "[exit 0]".into()];
        app.op_history.push(OpRecord {
            kind: ActionKind::Install,
            name: "Firefox".into(),
            success: true,
            detail: None,
            finished: SystemTime::now(),
        });
        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let mut scene = Scene::new();
        paint(&app, &mut scene, size, &theme, &text);
        let mut renderer = libluna_render::SoftwareRenderer::new(1120, 760);
        renderer.draw(&scene, 1.0, theme.colors.window_bg);
        let px = |point: Point| {
            let x = point.x as usize;
            let y = point.y as usize;
            let i = (y * 1120 + x) * 4;
            renderer.data()[i..i + 4].to_vec()
        };
        let lay = layout(size, &theme, app.sidebar_visible, app.select_mode);
        // Karta „Ostatnie operacje” (poniżej karty operacji w tle i źródeł).
        let header = theme.metrics.group.header;
        let gap = theme.metrics.group.gap;
        let row_h = 44.0;
        let op_row_h = 40.0;
        let shown_repos = app.repos.len().min(5).max(1);
        let shown_ops = app.op_history.len().min(4).max(1);
        let ops_top = lay.viewport.y()
            + (header + 64.0)
            + gap
            + (header + 8.0 + shown_repos as f64 * row_h)
            + gap;
        let ops_h = header + 8.0 + shown_ops as f64 * op_row_h;
        let ops_point = Point::new(lay.viewport.x() + 40.0, ops_top + ops_h * 0.75);
        assert_ne!(
            px(ops_point),
            px(Point::new(5.0, 5.0)),
            "strona Status powinna rysować kartę operacji"
        );
    }

    #[test]
    fn layout_is_stable_on_small_windows() {
        let theme = theme();
        let lay = layout(Size::new(420.0, 320.0), &theme, true, false);
        assert!(lay.viewport.width() > 0.0);
        assert!(lay.viewport.height() >= 0.0);
        assert!(grid_cols(lay.viewport.width()) >= 1);
    }

    #[test]
    fn plugins_page_shows_category_chips_and_filters() {
        use libluna_core::{ButtonState, PointerButton, PointerEvent};
        let overrides = Commands {
            catalog: Some("luna-plugin catalog".into()),
            ..Commands::default()
        };
        let plugins = RepoConfig {
            id: "plugins".into(),
            name: "Plugins".into(),
            backend: BackendKind::Custom,
            enabled: Enabled::Yes,
            remote: None,
            installation: None,
            probe: Some("luna-plugin".into()),
            overrides,
        };
        let cfg = StoreConfig {
            refresh_minutes: 60,
            metadata_refresh_hours: 24,
            privilege: Privilege::None,
            featured: Vec::new(),
            repos: vec![plugins],
            path: None,
            warning: None,
        };
        let mut app = App::from_config(cfg);
        app.raw.insert(
            "plugins".into(),
            vec![
                RawPackage {
                    id: "weather".into(),
                    name: "Weather".into(),
                    version: "1.0.0".into(),
                    description: "Weather widget".into(),
                    remote: None,
                    category: Some("Widgets".into()),

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
                RawPackage {
                    id: "clock".into(),
                    name: "Clock".into(),
                    version: "1.0.0".into(),
                    description: "Clock widget".into(),
                    remote: None,
                    category: Some("System".into()),

                    author: None,
                    license: None,
                    homepage: None,
                    image: None,
                },
            ],
        );
        app.rebuild_source_packages("plugins");
        app.rebuild_nav();
        app.go_to(Page::Plugins);

        let theme = theme();
        let text = TextEngine::none();
        let size = Size::new(1120.0, 760.0);
        let lay = layout_for(size, &theme, app.sidebar_visible, app.select_mode, true);
        assert!(!lay.chips.is_empty());
        assert!(lay.viewport.y() >= lay.chips.bottom());

        let mut scene = Scene::new();
        paint(&app, &mut scene, size, &theme, &text);

        let chips = category_chips(&app, &theme, &text, lay.chips);
        assert_eq!(chips.len(), 3); // All + Widgets + System
        let widgets = chips
            .iter()
            .find(|(category, _, _)| category.as_deref() == Some("Widgets"))
            .unwrap()
            .2
            .center();
        handle_events(
            &mut app,
            &[Event::PointerButton(PointerEvent {
                position: widgets,
                button: PointerButton::Left,
                state: ButtonState::Pressed,
                modifiers: Default::default(),
            })],
            size,
            &theme,
            &text,
        );
        assert_eq!(app.plugin_category.as_deref(), Some("Widgets"));
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.packages[app.view[0]].id, "weather");
    }
}
