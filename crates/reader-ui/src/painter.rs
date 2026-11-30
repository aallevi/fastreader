//! Draws the app with a theme, redrawing only what changed.
//!
//! Each frame builds a [`View`] snapshot per screen region and compares it
//! with the previous one. A word change repaints only the old and new word
//! boxes, so the SPI bus to the panel stays mostly idle while reading.
//!
//! Rules every theme follows: the word is centred, with nothing around it;
//! messages replace the title for a moment; info text appears only when
//! paused; buttons are rectangles (rounded, or bevelled in Windows 98);
//! nothing slides except text in the hold-to-scroll line view.

#[allow(unused_imports)]
use core_maths::CoreFloat;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use reader_core::app::{Battery, Feedback, Msg, Screen, Tone};
use reader_core::book::Pause;
use reader_core::settings::{Mode, Skip};
use reader_core::{App, Hit, Settings, Style};

use crate::canvas::{Canvas, Paint};
use crate::color::{mix, Rgb};
use crate::geom::Rect;
use crate::icons;
use crate::layout::{self, bookmark_corner, paper, highlight_button, hit_test, list_geom, header_buttons, toolbar, Button, Icon, Layout, RowKind};
use crate::text::{family, Face, Fonts};
use crate::theme::{ButtonStyle, Chrome, Theme};
use crate::themes::theme;

const WHITE: Rgb = 0xFFFFFF;
const BLACK: Rgb = 0x000000;
const W98_FACE: Rgb = 0xC0C0C0;

/// Reading word sizes (Small / Normal / Large) at 240 px height.
const WORD_PX: [f32; 3] = [30.0, 40.0, 52.0];
/// Page view text sizes.
const PAGE_PX: [f32; 3] = [14.0, 17.0, 21.0];

#[derive(Clone, PartialEq, Debug)]
enum Frame {
    Reading,
    Page,
    Overlay(Screen, Option<Hit>, Option<u32>, Settings, u16, u8),
}

/// Page number and, once known, the page count.
type PageInfo = Option<(usize, Option<usize>)>;

#[derive(Clone, PartialEq, Debug)]
struct View {
    look: Settings,
    frame: Frame,
    header: (String, Option<BatteryLook>, Option<u32>, Option<Hit>),
    word: (usize, u8, bool, u16, bool, Option<bool>, bool, bool),
    context: Option<(usize, i16)>,
    status: (i32, u64, Option<usize>, Option<usize>, bool),
    toolbar: (bool, Option<Hit>, u16, PageInfo),
    /// The current place (word, or page in page view) has a bookmark.
    corner: bool,
    /// The "welcome back" card, and the minutes away it shows.
    welcome: Option<Option<u64>>,
    /// A notice (a new version) over the reading screen.
    notice: bool,
    /// "Opening <title>…" in the middle (while a book loads).
    opening: Option<u8>,
    /// The paused picture's zoom, where, and whether the cross shows.
    zoom: (u8, (u16, u16), bool),
    /// "Sleepy time" on screen: which (battery or break), the number in its
    /// text (seconds left, or minutes read), and its hat's frame.
    warning: Option<(Sleepy, u64, usize)>,
    /// Which list the word is in: going in or out changes the margin and
    /// the guide lines, so the screen is drawn whole then (rare).
    list: Option<usize>,
    /// Which table (or referenced figure) is drawn below the word: the
    /// screen splits on the way in and joins on the way out.
    table: Option<usize>,
}

/// Everything that changes where pages break.
type PagesKey = (u8, u8, usize, i32, i32, u8, (u8, bool, bool, u8));

pub struct Ui {
    pub layout: Layout,
    pub fonts: Fonts,
    last: Option<View>,
    pages_key: Option<PagesKey>,
    /// Bounding box of the word on screen, so the next word only clears that.
    word_box: Rect,
    /// The page on screen: first word, highlighted phrase, highlight shown.
    page_drawn: Option<(usize, core::ops::Range<usize>, bool)>,
    /// The sentence under the word, when longer than fits: whether it can
    /// scroll up / down (the ▲▼ are shown and tappable only then).
    context_room: Option<(bool, bool)>,
    /// The word the sentence's scroll belongs to (a new word starts afresh).
    context_for: usize,
    /// The Description button on a picture, while it is shown.
    caption_button: Option<Rect>,
    /// The break reminder's "Continue" button, while it shows.
    continue_button: Option<Rect>,
}

impl Ui {
    pub fn new(w: u32, h: u32) -> Self {
        Ui { layout: Layout::new(w, h), fonts: Fonts::new(), last: None, pages_key: None, word_box: Rect::default(), page_drawn: None, context_room: None, context_for: usize::MAX, caption_button: None, continue_button: None }
    }

    /// Forces a full repaint next time (after wake-up, rotation...).
    pub fn invalidate(&mut self) {
        self.last = None;
        self.page_drawn = None;
    }

    /// The touch target under a point, in screen coordinates.
    pub fn hit(&self, app: &App, x: i32, y: i32) -> Option<Hit> {
        if let (Some(b), true) = (self.continue_button, app.rest_warning) {
            if b.inset(-4, -4).contains(x, y) {
                return Some(Hit::Continue);
            }
        }
        // A picture with a description, tapped while reading: pause on it
        // and show the description (the Description button stays for
        // later, while paused).
        if app.screen == Screen::Reading && app.reader.is_playing() && app.reader.on_picture() && app.reader.book.caption(app.reader.pos()).is_some() && self.layout.stage.contains(x, y) {
            return Some(Hit::Picture);
        }
        // A paused picture: + / −, and the (maybe hidden) cross when zoomed.
        if app.screen == Screen::Reading && !app.reader.is_playing() && app.reader.on_picture() {
            let ([plus, minus], pad) = zoom_controls(&self.layout, self.layout.stage);
            if plus.inset(-4, -4).contains(x, y) {
                return Some(Hit::Zoom { closer: true });
            }
            if minus.inset(-4, -4).contains(x, y) {
                return Some(Hit::Zoom { closer: false });
            }
            if app.zoom > 1 {
                if let Some(k) = pad.iter().position(|r| r.inset(-3, -3).contains(x, y)) {
                    return Some(Hit::Pan(k as u8));
                }
                if self.layout.stage.contains(x, y) && self.caption_button.is_none_or(|b| !b.inset(-6, -6).contains(x, y)) {
                    return Some(Hit::Pan(4)); // shows the cross again
                }
            }
        }
        if let (Some(b), Screen::Reading, false) = (self.caption_button, app.screen, app.reader.is_playing()) {
            if b.inset(-6, -6).contains(x, y) {
                return Some(Hit::Caption);
            }
        }
        if let (Some((up, down)), Screen::Reading, false) = (self.context_room, app.screen, app.reader.is_playing()) {
            let [a, b] = layout::context_arrows(&self.layout);
            if a.contains(x, y) {
                return Some(Hit::ContextScroll { down: false, room: up });
            }
            if b.contains(x, y) {
                return Some(Hit::ContextScroll { down: true, room: down });
            }
        }
        hit_test(app, &self.layout, x, y)
    }

    /// Paints what changed and returns the rectangles to send to the panel.
    pub fn paint(&mut self, app: &mut App, now: u64, cv: &mut Canvas) -> Vec<Rect> {
        if app.screen == Screen::Page || app.settings.mode() == Mode::Page {
            self.paginate(app);
        }
        // Past the counted pages: lay out the page on screen so a page turn
        // knows where it ends.
        app.page_hint = None;
        if app.screen == Screen::Page && app.page_index().is_none() {
            let th = theme(app.settings.theme);
            let start = page_start(app);
            let (_, next) = layout_page(&mut self.fonts, app, page_area(th, &self.layout), start, &self.layout);
            app.page_hint = Some((start as u32, next as u32));
        }
        if app.reader.pos() != self.context_for {
            self.context_for = app.reader.pos();
            app.context_scroll = 0;
        }
        let th = theme(app.settings.theme);
        cv.linear_text = th.light_on_dark;
        let l = self.layout;
        let lit = app.lit(now);
        let frame = match app.screen {
            Screen::Reading | Screen::Line { .. } => Frame::Reading,
            Screen::Page => Frame::Page,
            s => Frame::Overlay(s, lit, app.toast().map(|t| t.serial), app.settings, app.reader.wpm(), app.reader.chunk()),
        };
        let paused = !app.reader.is_playing();
        let mut look = app.settings;
        look.pos = 0;
        look.wpm = 0;
        let view = View {
            look,
            frame,
            // The title bar's buttons show their press (menu key or a tap).
            header: (header_title(app), app.battery.map(|b| battery_look(&b, now)), app.toast().map(|t| t.serial), lit.filter(|h| matches!(h, Hit::Group(_) | Hit::Key(reader_core::Key::Menu) | Hit::Highlight))),
            word: (
                app.reader.pos(),
                app.reader.chunk(),
                matches!(app.screen, Screen::Line { .. }),
                // While the ticker glides, every frame is a new picture.
                if app.animating() { (app.reader.progress(now) * 256.0) as u16 } else { 0 },
                // A picture shows its Description button only while paused.
                paused && app.reader.on_picture(),
                // Each half of a split long word is its own frame (same position).
                app.reader.split_part(),
                // The Description button pressed, or the side marks blinked off.
                lit == Some(Hit::Caption) || app.aside_blink(now),
                // A table's grid flashing before a cell.
                app.grid_flash(now),
            ),
            context: (paused || matches!(app.screen, Screen::Line { .. })).then_some((app.reader.pos(), app.context_scroll)),
            status: (progress_px(app, &l), app.reader.ms_left() / 60_000, app.page_index(), app.reader.book.chapter_index(app.reader.pos()), paused),
            toolbar: (app.reader.is_playing(), lit, app.reader.wpm(), app.page_index().map(|i| (i, app.pages_done.then_some(app.pages.len())))),
            corner: place_bookmarked(app),
            welcome: app.welcome.map(|w| w.away(now).map(|ms| ms / 60_000)),
            notice: app.notice.is_some(),
            opening: app.opening,
            zoom: (app.zoom, app.pan, app.zoom > 1 && now < app.dpad_until),
            warning: battery_warning(app, now),
            list: {
                let b = &app.reader.book;
                let at = app.reader.shown().start as u32;
                b.lists.iter().position(|l| l.items[0].0 <= at && at < l.end)
            },
            table: table_below(app).map(|(t, _)| t as *const _ as usize).or_else(|| figure_below(app).map(|p| usize::MAX - p)),
        };
        let old = self.last.take();
        // A bookmark appearing or going is rare: repaint all, simply.
        let full = old.as_ref().is_none_or(|o| o.look != view.look || o.frame != view.frame || o.corner != view.corner || o.welcome != view.welcome || o.notice != view.notice || o.opening != view.opening || o.zoom != view.zoom || o.warning.is_some() != view.warning.is_some() || o.list != view.list || o.table != view.table);
        let f = &mut self.fonts;
        let word_box = &mut self.word_box;
        let mut damage = Vec::new();
        let ctx = Ctx { th, l: &l, app, now };
        let mut room: Option<Option<(bool, bool, i16)>> = None;

        if app.screen.is_overlay() {
            if full {
                draw_list(f, cv, &ctx);
                damage.push(l.screen);
            }
        } else if full {
            cv.paint_rect(l.screen, Paint::Vertical(th.desktop));
            draw_header(f, cv, &ctx);
            clear(cv, th, &l, l.stage);
            if app.screen == Screen::Page {
                draw_page(f, cv, &ctx, None);
                self.page_drawn = Some((page_start(app), app.reader.shown(), page_highlight(app)));
            } else {
                *word_box = draw_word(f, cv, &ctx);
                room = Some(draw_context(f, cv, &ctx));
            }
            draw_status(f, cv, &ctx);
            draw_toolbar(f, cv, &ctx);
            if app.notice.is_some() {
                draw_notice(f, cv, &ctx);
            } else if app.welcome.is_some() {
                draw_welcome(f, cv, &ctx);
            }
            draw_corner(cv, &ctx, view.corner);
            damage.push(l.screen);
        } else if let Some(o) = &old {
            if o.header != view.header {
                draw_header(f, cv, &ctx);
                damage.push(l.header);
            }
            if app.welcome.is_some() || app.notice.is_some() {
                // The card stays as drawn; only the numbers below may change.
                if o.status != view.status {
                    draw_status(f, cv, &ctx);
                    damage.push(l.status);
                }
            } else if app.screen == Screen::Page {
                let now_drawn = (page_start(app), app.reader.shown(), page_highlight(app));
                if self.page_drawn.as_ref() != Some(&now_drawn) {
                    // Same page, highlight moved: redraw only the lines it left and entered.
                    // A highlight on a picture is drawn a little outside its
                    // line: leaving or reaching one redraws the page whole.
                    let book = &app.reader.book;
                    let pic = |r: &core::ops::Range<usize>| r.clone().any(|i| book.word(i).is_some_and(|w| book.is_image(w)));
                    let partial = self.page_drawn.as_ref().filter(|d| d.0 == now_drawn.0 && !pic(&d.1) && !pic(&now_drawn.1)).map(|d| d.1.clone());
                    let rects = draw_page(f, cv, &ctx, partial);
                    let corner = bookmark_corner(app, &l).rect;
                    let touches = |r: &Rect| rects.iter().any(|d| !d.intersect(r).is_empty());
                    if view.corner {
                        // A folded corner's soft shadow can't be drawn twice:
                        // lines redrawn next to it bring the page back whole.
                        let near = Rect::new(corner.x - l.i(12.0), corner.y, corner.w + l.i(12.0), corner.h + l.i(12.0));
                        if touches(&near) {
                            damage.extend(draw_page(f, cv, &ctx, None));
                            draw_corner(cv, &ctx, true);
                            damage.push(corner);
                        } else {
                            damage.extend(rects);
                        }
                    } else {
                        // The fold's hint is solid pixels: redrawn where lines ran under it.
                        if touches(&corner) {
                            draw_corner(cv, &ctx, false);
                            damage.push(corner);
                        }
                        damage.extend(rects);
                    }
                    self.page_drawn = Some(now_drawn);
                }
                if o.status != view.status {
                    draw_status(f, cv, &ctx);
                    damage.push(l.status);
                }
            } else {
                if o.word != view.word {
                    // Clear just the previous word, draw the new one, push both boxes.
                    clear(cv, th, &l, *word_box);
                    // A picture reaches the page corner: clear it too, so the
                    // corner is redrawn once on top (its shadow doesn't build up).
                    let corner = bookmark_corner(app, &l).rect;
                    let at_corner = app.reader.on_picture() || app.grid_flash(now) || !word_box.intersect(&corner).is_empty();
                    if at_corner {
                        clear(cv, th, &l, corner.intersect(&paper(th, &l)));
                    }
                    let new_box = draw_word(f, cv, &ctx);
                    // A picture covers the sentence area too: push its whole box
                    // (not just the word area), or its lower half never reaches
                    // the panel and lingers under the next words.
                    damage.push(word_box.union(&new_box).intersect(&l.stage));
                    // A picture arriving or leaving covers the page corner:
                    // put the corner (and its bookmark) back on top.
                    if at_corner || !new_box.intersect(&corner).is_empty() {
                        draw_corner(cv, &ctx, view.corner);
                        damage.push(corner);
                    }
                    *word_box = new_box;
                }
                if o.context != view.context {
                    room = Some(draw_context(f, cv, &ctx));
                    damage.push(l.context);
                    if th.chrome == Chrome::Win98 {
                        damage.push(l.status); // one pane with the numbers
                    }
                }
                if o.status != view.status {
                    draw_status(f, cv, &ctx);
                    damage.push(l.status);
                }
            }
            if o.toolbar != view.toolbar {
                draw_toolbar(f, cv, &ctx);
                damage.push(l.toolbar);
            }
        }
        let mut view = view;
        if let Some(r) = room {
            // Keep the scroll in range, and remember whether the arrows are live.
            self.context_room = r.map(|(up, down, _)| (up, down));
            if let Some((_, _, scroll)) = r {
                app.context_scroll = scroll;
            }
            view.context = view.context.map(|(p, _)| (p, app.context_scroll));
        }
        if app.screen != Screen::Reading || app.reader.is_playing() {
            self.context_room = None;
        }
        // The Description button is live only on a paused picture that has one.
        self.caption_button = None;
        if app.screen == Screen::Reading && !app.reader.is_playing() && app.reader.on_picture() && app.reader.book.caption(app.reader.pos()).is_some() {
            let p = paper(th, &l);
            let area = Rect::new(l.word.x, l.word.y, l.word.w, l.context.bottom() - l.word.y).intersect(&p);
            self.caption_button = Some(caption_button_rect(&l, area, &mut self.fonts, th));
        }
        // Opening a book: a small box in the middle, on top (the reader can't
        // answer until the book is in).
        if let Some(i) = view.opening.filter(|_| full) {
            let ctx = Ctx { th, l: &l, app, now };
            damage.push(draw_opening(&mut self.fonts, cv, &ctx, i));
        }
        // The battery warning sits on top of everything: drawn again after
        // anything changed, and as it counts down.
        if !app.screen.is_overlay() {
            if let Some((why, secs, frame)) = view.warning {
                let ctx = Ctx { th, l: &l, app, now };
                let spot = warning_rect(&ctx);
                let was = old.as_ref().and_then(|o| o.warning);
                if full || damage.iter().any(|d| !d.intersect(&spot).is_empty()) {
                    // New, or something under it was redrawn: the whole window.
                    damage.push(draw_battery_warning(&mut self.fonts, cv, &ctx, why, secs, frame, Redraw::Window));
                } else if was.map(|w| (w.0, w.1)) != Some((why, secs)) {
                    damage.push(draw_battery_warning(&mut self.fonts, cv, &ctx, why, secs, frame, Redraw::Inside));
                } else if was.map(|w| w.2) != Some(frame) {
                    damage.push(draw_battery_warning(&mut self.fonts, cv, &ctx, why, secs, frame, Redraw::Hat));
                }
            }
        }
        self.continue_button = matches!(view.warning, Some((Sleepy::Break, ..))).then(|| {
            let ctx = Ctx { th, l: &l, app, now };
            warning_buttons(&ctx)[1]
        });
        self.last = Some(view);
        damage
    }

    /// Splits the book into pages for the current font, size and screen, a
    /// few dozen per frame in the background. Until the count reaches the
    /// reader, the page on screen starts at its paragraph (see `page_start`).
    fn paginate(&mut self, app: &mut App) {
        const PAGES_PER_FRAME: usize = 24;
        let l = self.layout;
        let th = theme(app.settings.theme);
        let area = page_area(th, &l);
        let st = &app.settings;
        let key = (st.font, st.size, app.reader.book.len(), area.w, area.h, st.theme, (st.spacing, st.indent, st.justify, st.phrase));
        if self.pages_key != Some(key) || app.pages.is_empty() {
            app.pages = alloc::vec![0];
            app.pages_done = app.reader.book.is_empty();
            self.pages_key = Some(key);
        }
        let n = app.reader.book.len();
        // A fixed amount of work per frame, however far into the book the
        // reader is: the page on screen never waits for the count.
        for _ in 0..PAGES_PER_FRAME {
            if app.pages_done {
                break;
            }
            let start = *app.pages.last().unwrap() as usize;
            let (_, next) = layout_page(&mut self.fonts, app, area, start, &l);
            if next >= n || next <= start {
                app.pages_done = true;
            } else {
                app.pages.push(next as u32);
            }
        }
    }
}

struct Ctx<'a> {
    th: &'static Theme,
    l: &'a Layout,
    app: &'a App,
    now: u64,
}

fn progress_px(app: &App, l: &Layout) -> i32 {
    (app.reader.permille() as i32 * (l.screen.w - 2 * l.i(12.0))) / 1000
}

/// The chapter you are in, else the book title.
fn header_title(app: &App) -> String {
    let b = &app.reader.book;
    match b.chapter_index(app.reader.pos()) {
        Some(c) => b.chapters()[c].1.clone(),
        None => b.title.clone(),
    }
}

fn up(th: &Theme, s: &str) -> String {
    if th.upper { s.to_uppercase() } else { s.to_string() }
}

/// Repaints the background under `r` inside the stage (including frames).
fn clear(cv: &mut Canvas, th: &Theme, l: &Layout, r: Rect) {
    let p = paper(th, l);
    match th.chrome {
        Chrome::Scrivener => {
            cv.fill(r, th.desktop[0].1);
            cv.fill(Rect::new(p.right(), p.y, l.i(3.0), p.h).intersect(&r), mix(th.desktop[0].1, BLACK, 90));
            // A visible edge, so the margins read even when light bleeds.
            if th.light_on_dark {
                cv.fill(Rect::new(p.x - 1, p.y, 1, p.h).intersect(&r), th.guide);
                cv.fill(Rect::new(p.right(), p.y, 1, p.h).intersect(&r), th.guide);
            }
        }
        Chrome::Win98 => {
            cv.fill(r.intersect(&l.stage), W98_FACE);
            cv.clip(r);
            bevel(cv, Rect::new(p.x - 2, p.y - 2, p.w + 4, p.h + 4), true);
            cv.unclip();
        }
        _ => {}
    }
    cv.fill(r.intersect(&p), th.page);
}

/// A word's text for running text (ticker, context, line view): pictures
/// show as a short placeholder there.
fn running_text(book: &reader_core::Book, w: reader_core::Word) -> &str {
    if book.is_image(w) { "[figure]" } else { book.text_of(w) }
}

/// "3 sentences forward", "1 page back", or "Back where you started".
fn moved(net: i16, one: &str, many: &str, per: i32) -> String {
    let n = net.unsigned_abs() as i32 * per;
    if n == 0 {
        return "Back where you started".into();
    }
    format!("{n} {} {}", if n == 1 { one } else { many }, if net > 0 { "forward" } else { "back" })
}

/// Whether the place on screen has a bookmark: the word(s) shown, or in
/// page view anything on the page.
fn place_bookmarked(app: &App) -> bool {
    match app.screen {
        Screen::Page => {
            let start = page_start(app);
            let end = app.page_index().and_then(|i| app.pages.get(i + 1)).map_or(app.reader.shown().end, |&e| e as usize);
            app.bookmarked(start..end.max(start + 1))
        }
        Screen::Reading | Screen::Line { .. } => app.bookmarked(app.reader.shown()),
        _ => false,
    }
}

/// The page's top-right corner. Bookmarked: dog-eared, the flap folded down
/// over the page with a soft shadow. Otherwise a faint fold line hints that
/// the corner can be folded.
/// After a break: which book is open, where, and how long ago, over the
/// word and sentence area until ▶ or a touch.
fn draw_welcome(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    let area = l.word.union(&l.context).intersect(&paper(th, l));
    clear(cv, th, l, area);
    let b = &app.reader.book;
    let pos = app.reader.pos();
    let mut lines: Vec<(String, bool, f32)> = Vec::new(); // text, bold, size
    lines.push((up(th, "Welcome back"), false, 11.0));
    lines.push((b.title.clone(), true, 17.0));
    if !b.author.is_empty() {
        lines.push((b.author.clone(), false, 13.0));
    }
    let mut place = Vec::new();
    if let Some(ci) = b.chapter_index(pos) {
        place.push(b.chapters()[ci].1.clone());
    }
    place.push(format!("{}%", app.reader.permille() / 10));
    lines.push((place.join("  ·  "), false, 12.0));
    if let Some(ms) = app.welcome.and_then(|w| w.away(c.now)) {
        lines.push((format!("Last read {} ago", ago(ms)), false, 12.0));
    }
    lines.push((up(th, "Press play to continue"), false, 11.0));
    let gap = l.px(6.0);
    let total: f32 = lines.iter().map(|(_, _, s)| l.px(*s) + gap).sum::<f32>() - gap;
    let mut y = area.cy() - total / 2.0;
    let max = area.w as f32 - l.px(24.0);
    let n = lines.len();
    for (k, (t, bold, size)) in lines.into_iter().enumerate() {
        let px = l.px(size);
        let face = if bold { th.ui.1 } else { th.ui.0 };
        let dim = k == 0 || k == n - 1;
        let w = f.measure(face, px, &t).min(max);
        y += px;
        f.draw_fit(cv, face, px, &t, area.cx() - w / 2.0, y - px * 0.2, max, if dim { th.dim } else { th.text });
        y += gap;
    }
}

/// A notice over the word and sentence area: its title, its lines as a
/// short list, and what ▶ does.
fn draw_notice(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    let Some(n) = &app.notice else { return };
    let area = l.word.union(&l.context).intersect(&paper(th, l));
    clear(cv, th, l, area);
    let x = area.x as f32 + l.px(16.0);
    let max = area.w as f32 - l.px(32.0);
    let mut y = area.y as f32 + l.px(26.0);
    f.draw_fit(cv, th.ui.1, l.px(15.0), &n.title, x, y, max, th.text);
    y += l.px(8.0);
    let line = l.px(16.0);
    let room = ((area.bottom() as f32 - l.px(24.0) - y) / line).max(0.0) as usize;
    for t in n.lines.iter().take(room) {
        y += line;
        f.draw(cv, th.ui.0, l.px(12.0), "•", x, y, th.dim);
        f.draw_fit(cv, th.ui.0, l.px(12.0), t, x + l.px(12.0), y, max - l.px(12.0), th.text);
    }
    let foot = up(th, "Press play to download · touch to close");
    f.draw_fit(cv, th.ui.0, l.px(11.0), &foot, x, area.bottom() as f32 - l.px(10.0), max, th.dim);
}

/// "25 min", "3 h 10 min", "2 days".
fn ago(ms: u64) -> String {
    let min = ms / 60_000;
    match min {
        0 => "less than a minute".into(),
        1..=59 => format!("{min} min"),
        60..=2879 if min.is_multiple_of(60) => format!("{} h", min / 60),
        60..=2879 => format!("{} h {} min", min / 60, min % 60),
        _ => format!("{} days", min / 1440),
    }
}

fn draw_corner(cv: &mut Canvas, c: &Ctx, marked: bool) {
    let (th, l, app) = (c.th, c.l, c.app);
    if !matches!(app.screen, Screen::Reading | Screen::Page | Screen::Line { .. }) {
        return;
    }
    let r = bookmark_corner(app, l).rect;
    let (x0, y0, s) = (r.x as f32, r.y as f32, r.w as f32);
    if !marked {
        // The hint of a fold: solid pixels, not blended, so drawing it again
        // (after nearby lines are redrawn) leaves it exactly the same.
        let colour = mix(th.page, th.text, 45);
        let (ax, ay, bx, by) = (x0 + s * 0.35, y0 + 1.0, x0 + s - 1.0, y0 + s * 0.65);
        let steps = (bx - ax).abs().max((by - ay).abs()).ceil().max(1.0) as i32;
        let w = l.i(1.0).max(1);
        for k in 0..=steps {
            let t = k as f32 / steps as f32;
            cv.fill(Rect::new((ax + (bx - ax) * t).round() as i32, (ay + (by - ay) * t).round() as i32, w, w), colour);
        }
        return;
    }
    if th.chrome == Chrome::Win98 {
        draw_corner_98(cv, th, r);
        return;
    }
    // What lies behind the page shows where the corner was.
    let behind = match th.chrome {
        Chrome::Scrivener => th.desktop[0].1,
        _ => mix(th.page, BLACK, 95),
    };
    cv.polygon(&[(x0, y0), (x0 + s, y0), (x0 + s, y0 + s)], behind);
    // Soft shadow under the flap, then the flap itself (the paper's back side).
    cv.clip(Rect::new(r.x - l.i(10.0), r.y, r.w + l.i(10.0), r.h + l.i(10.0)));
    cv.glow(x0 + s * 0.3, y0 + s * 0.78, s * 0.8, s * 0.55, BLACK, 110);
    cv.unclip();
    let flap = mix(th.page, BLACK, 38);
    cv.polygon(&[(x0, y0), (x0 + s, y0 + s), (x0, y0 + s)], flap);
    // The crease catches the light.
    cv.line((x0 + 0.5, y0 + 0.5), (x0 + s - 0.5, y0 + s - 0.5), l.px(1.0), mix(th.page, WHITE, 120));
}

/// The dog-ear the Windows 98 way: whole pixels, no blur. The desktop teal
/// shows through the cut, the flap is button grey with the classic bevel
/// (white on the lit fold, dark grey and black on the edges away from the
/// light) and its shadow is a hard 50% checkerboard, as 98 drew shadows.
fn draw_corner_98(cv: &mut Canvas, th: &Theme, r: Rect) {
    let n = r.w;
    let (x0, y0) = (r.x, r.y);
    let px = |cv: &mut Canvas, x: i32, y: i32, c: Rgb| cv.fill(Rect::new(x, y, 1, 1), c);
    let face = 0xC0C0C0;
    for j in 0..n {
        for i in 0..n {
            let (x, y) = (x0 + i, y0 + j);
            if i > j {
                px(cv, x, y, th.desktop[0].1); // cut away: the desktop behind
            } else {
                px(cv, x, y, face); // the flap
            }
        }
    }
    // Shadow: dithered, one pixel down-left of the flap's outer edges.
    for k in 0..n + 2 {
        for (x, y) in [(x0 - 2, y0 + k), (x0 - 1 + k - 2, y0 + n + 1), (x0 - 1, y0 + k + 1), (x0 + k - 2, y0 + n)] {
            if (x + y) % 2 == 0 && y > y0 && x < x0 + n {
                px(cv, x, y, 0x000000);
            }
        }
    }
    // Bevel: the fold catches the light; the outer edges are in shade.
    for k in 0..n {
        px(cv, x0 + k, y0 + k, 0xFFFFFF);
        if k + 1 < n {
            px(cv, x0 + k + 1, y0 + k, 0x808080);
        }
        px(cv, x0, y0 + k, 0x808080);
        px(cv, x0 + k, y0 + n - 1, 0x000000);
        px(cv, x0 - 1, y0 + k, 0x000000);
    }
}

/// Windows 98 two-pixel bevel around `r` (raised, or sunken when `pressed`).
fn bevel(cv: &mut Canvas, r: Rect, sunken: bool) {
    let (tl_out, tl_in, br_in, br_out) = if sunken { (0x808080, BLACK, 0xDFDFDF, WHITE) } else { (WHITE, 0xDFDFDF, 0x808080, BLACK) };
    cv.fill(Rect::new(r.x, r.y, r.w, 1), tl_out);
    cv.fill(Rect::new(r.x, r.y, 1, r.h), tl_out);
    cv.fill(Rect::new(r.x + 1, r.y + 1, r.w - 2, 1), tl_in);
    cv.fill(Rect::new(r.x + 1, r.y + 1, 1, r.h - 2), tl_in);
    cv.fill(Rect::new(r.x + 1, r.bottom() - 2, r.w - 2, 1), br_in);
    cv.fill(Rect::new(r.right() - 2, r.y + 1, 1, r.h - 2), br_in);
    cv.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), br_out);
    cv.fill(Rect::new(r.right() - 1, r.y, 1, r.h), br_out);
}

/// Windows' dotted focus rectangle (every other pixel).
fn focus_dots(cv: &mut Canvas, r: Rect) {
    for x in (r.x..r.right()).step_by(2) {
        cv.fill(Rect::new(x, r.y, 1, 1), BLACK);
        cv.fill(Rect::new(x, r.bottom() - 1, 1, 1), BLACK);
    }
    for y in (r.y..r.bottom()).step_by(2) {
        cv.fill(Rect::new(r.x, y, 1, 1), BLACK);
        cv.fill(Rect::new(r.right() - 1, y, 1, 1), BLACK);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bar,
    Primary,
    Row,
}

/// Draws a button face; returns the colour for its icon/text.
fn button(cv: &mut Canvas, th: &Theme, l: &Layout, r: Rect, kind: Kind, hot: bool) -> Rgb {
    if th.chrome == Chrome::Win98 {
        if kind == Kind::Row && hot {
            // Selected menu row: pushed in, with the classic dotted focus box.
            cv.fill(r, W98_FACE);
            bevel(cv, r, true);
            focus_dots(cv, r.inset(4, 4));
            return BLACK;
        }
        cv.fill(r, W98_FACE);
        if kind == Kind::Primary {
            // The default button gets the extra black frame.
            cv.fill(r, BLACK);
            cv.fill(r.inset(1, 1), W98_FACE);
            bevel(cv, r.inset(1, 1), hot);
        } else {
            bevel(cv, r, hot);
        }
        return BLACK;
    }
    let style: ButtonStyle = match (kind, hot) {
        (Kind::Bar, false) => th.button,
        (Kind::Bar, true) => th.button_hot,
        (Kind::Primary, false) => th.primary,
        (Kind::Primary, true) => th.primary_hot,
        (Kind::Row, false) => th.row,
        (Kind::Row, true) => th.row_sel,
    };
    let rad = l.px(th.radius.max(2.0)) + if kind == Kind::Row { 0.0 } else { l.px(1.0) };
    cv.rrect(r, rad, Paint::Solid(style.edge));
    let inner = r.inset(1, 1);
    cv.rrect(inner, (rad - 1.0).max(0.0), Paint::Vertical(style.face));
    if th.chrome == Chrome::Vista {
        // Aero gloss: a soft white line just inside the top edge.
        cv.rrect_alpha(Rect::new(inner.x + 1, inner.y, inner.w - 2, 1), 0.0, Paint::Solid(WHITE), 110);
    }
    style.text
}

/// An icon's size on its button: never so big that, nudged a pixel when
/// pressed, it touches the edge (the title bar's buttons are short).
fn icon_size(l: &Layout, b: &Button) -> f32 {
    let want = if b.primary { l.px(20.0) } else { l.px(17.0) };
    want.min(b.rect.h as f32 - l.px(4.0))
}

fn draw_icon_button(cv: &mut Canvas, th: &Theme, l: &Layout, b: &Button, hot: bool) {
    let kind = if b.primary { Kind::Primary } else { Kind::Bar };
    let c = button(cv, th, l, b.rect, kind, hot);
    let off = if th.chrome == Chrome::Win98 && hot { 1.0 } else { 0.0 };
    let size = icon_size(l, b);
    icons::draw(cv, b.icon, b.rect.cx() + off, b.rect.cy() + off, size, c);
}

/// The four menu buttons' own colours (Menu buttons: Colourful), like a
/// child's toy: red Settings, blue Book, green Library, yellow Text.
const MENU_COLOURS: [Rgb; 4] = [0xE0362C, 0x1E7FD8, 0x2FA24A, 0xF2A900];

/// One of the four title-bar menu buttons. `open`: its menu is on screen,
/// so it stays pressed in (amber, the colour of "current" everywhere, or
/// its own colour brighter when colourful); `hot`: a finger is on it.
fn draw_menu_button(cv: &mut Canvas, c: &Ctx, b: &Button, k: usize, open: bool, hot: bool) {
    let (th, l) = (c.th, c.l);
    let colourful = c.app.settings.menu_colours;
    if !colourful && !open {
        draw_icon_button(cv, th, l, b, hot);
        return;
    }
    let pressed = open || hot;
    let (face, ink) = if colourful {
        let base = MENU_COLOURS[k];
        // Pressed lights up: brighter, still pressed in.
        (if pressed { mix(base, WHITE, 70) } else { base }, WHITE)
    } else {
        // The same amber as the current list item and table cell.
        marker_colour(th)
    };
    let r = b.rect;
    if th.chrome == Chrome::Win98 {
        cv.fill(r, face);
        bevel(cv, r, pressed);
    } else {
        let rad = th.radius.max(3.0);
        cv.rrect(r, rad, Paint::Solid(face));
        if pressed {
            // Pressed in: a shadow along the top inside edge.
            cv.fill(Rect::new(r.x + 2, r.y + 1, r.w - 4, 1), mix(face, BLACK, 90));
            cv.fill(Rect::new(r.x + 2, r.y + 2, r.w - 4, 1), mix(face, BLACK, 40));
        } else {
            // Raised: light on top.
            cv.fill(Rect::new(r.x + 3, r.y + 1, r.w - 6, 1), mix(face, WHITE, 90));
        }
        cv.rrect_stroke(r, rad, mix(face, BLACK, 110));
    }
    let off = if pressed { l.px(1.0) } else { 0.0 };
    icons::draw(cv, b.icon, r.cx() + off, r.cy() + off, icon_size(l, b), ink);
}

fn bar_bg(cv: &mut Canvas, th: &Theme, r: Rect, top_edge: bool) {
    match th.chrome {
        Chrome::Vista => {
            cv.paint_rect(r, Paint::Vertical(th.bar));
            cv.fill(Rect::new(r.x, r.y, r.w, 1), mix(th.bar[0].1, WHITE, 90));
            let seam = if top_edge { r.y } else { r.bottom() - 1 };
            cv.fill(Rect::new(r.x, seam, r.w, 1), 0x071521);
        }
        Chrome::Scrivener => cv.paint_rect(r, Paint::Vertical(th.bar)),
        Chrome::Win98 => {
            if top_edge {
                // The grey window body with a raised top edge.
                cv.fill(r, W98_FACE);
                cv.fill(Rect::new(r.x, r.y, r.w, 1), WHITE);
            } else {
                cv.fill(r, W98_FACE);
                cv.paint_rect(r.inset(2, 2), Paint::Horizontal(th.bar));
            }
        }
    }
}

/// Text colours on the bottom bar.
fn bar_label_colours(th: &Theme) -> (Rgb, Rgb) {
    match th.chrome {
        Chrome::Win98 => (BLACK, 0x404040),
        _ => (th.bar_text, th.bar_dim),
    }
}

// ------------------------------------------------------------------ header

/// The battery level's colour: green above half, orange down to a fifth,
/// red below; deeper shades on the light grey 98 bar.
fn battery_colour(th: &Theme, percent: u8) -> Rgb {
    let light_bar = th.chrome == Chrome::Win98;
    match (percent, light_bar) {
        (51.., false) => 0x5BD46A,
        (20..=50, false) => 0xFFAE34,
        (_, false) => 0xFF5C50,
        (51.., true) => 0x0E7A22,
        (20..=50, true) => 0xB45A00,
        (_, true) => 0xC0180C,
    }
}

/// What the battery shows, and the frame of its little animation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BatteryLook {
    /// "(82%)": the level in battery brackets.
    Level(u8),
    /// "(⚡)": charging, no number (the colour tells the level).
    Charging(u8),
    /// "(!)": very low, reading goes on.
    Low,
    /// "( )" with z's floating out of the tip (which ones, bit 0 = the
    /// lowest): about to sleep.
    Sleepy(u8),
}

/// The battery's look right now. Full shows the number again (charging
/// has stopped).
fn battery_look(b: &Battery, now: u64) -> BatteryLook {
    use reader_core::app::BATTERY_LOW;
    if b.percent >= 100 {
        BatteryLook::Level(100)
    } else if b.charging {
        BatteryLook::Charging(b.percent)
    } else if b.sleepy() {
        BatteryLook::Sleepy(reader_core::app::z_mask(now))
    } else if b.percent <= BATTERY_LOW {
        BatteryLook::Low
    } else {
        BatteryLook::Level(b.percent)
    }
}

/// One battery bracket, "(" (dir 1, `edge` its left side) or ")" (dir -1,
/// `edge` its right side): a rounded stroke with short arms, drawn as one
/// shape so it is smoothed once.
#[allow(clippy::too_many_arguments)]
fn bracket(cv: &mut Canvas, edge: f32, dir: f32, top: f32, bot: f32, arm: f32, r: f32, lw: f32, c: Rgb) {
    let mut pts: Vec<(f32, f32)> = Vec::new();
    let arc = |pts: &mut Vec<(f32, f32)>, cx: f32, cy: f32, rad: f32, from: f32, to: f32| {
        for k in 0..=4 {
            let a = from + (to - from) * k as f32 / 4.0;
            pts.push((edge + dir * (cx + rad * libm::cosf(a)), cy + rad * libm::sinf(a)));
        }
    };
    let pi = core::f32::consts::PI;
    // Outer edge: top arm, round corner, side, round corner, bottom arm.
    pts.push((edge + dir * arm, top));
    arc(&mut pts, r, top + r, r, -pi / 2.0, -pi);
    arc(&mut pts, r, bot - r, r, pi, pi / 2.0);
    pts.push((edge + dir * arm, bot));
    // Inner edge, back up.
    let ri = (r - lw).max(0.3);
    pts.push((edge + dir * arm, bot - lw));
    arc(&mut pts, r, bot - r, ri, pi / 2.0, pi);
    arc(&mut pts, r, top + r, ri, pi, 3.0 * pi / 2.0);
    pts.push((edge + dir * arm, top + lw));
    cv.shape(&pts, c);
}

/// The battery, top-right: the level in battery brackets "(82%)", the
/// brackets being the battery's two ends and the tip after them. Charging:
/// a bolt instead of the number; very low: "(!)"; about to sleep: empty
/// with z's floating out. The tip never moves (room for the z's is kept to
/// its right). Returns where the title must end.
fn draw_battery(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, b: Battery, right: f32) -> f32 {
    let (th, l) = (c.th, c.l);
    let look = battery_look(&b, c.now);
    let small = l.px(11.0);
    // Always Atkinson Hyperlegible bold (its slashed zero, its brackets),
    // whatever the theme's title-bar font.
    let face = family(0).face(Style::BOLD);
    let colour = match look {
        BatteryLook::Low | BatteryLook::Sleepy(_) => battery_colour(th, 0),
        BatteryLook::Level(p) | BatteryLook::Charging(p) => battery_colour(th, p),
    };
    // The brackets are exactly the font's "(": its height and stroke.
    // Centred in the title bar's height (the brackets span the font's "(",
    // 0.668 of the size above the baseline, 0.161 below).
    let bar = l.header;
    let base = bar.cy() + small * (0.668 - 0.161) / 2.0;
    let (top, bot) = (base - small * 0.668, base + small * 0.161);
    let lw = (small * 0.106).max(1.0);
    let (arm, rad, gap) = (l.px(2.6), l.px(2.4), l.px(1.4));
    let text = match look {
        BatteryLook::Level(p) => Some(format!("{p}%")),
        BatteryLook::Low => Some(String::from("!")),
        _ => None,
    };
    let inner = match look {
        BatteryLook::Level(_) => f.measure(face, small, text.as_deref().unwrap_or("")),
        BatteryLook::Charging(_) => l.px(8.0),
        BatteryLook::Low | BatteryLook::Sleepy(_) => f.measure(face, small, "!"),
    };
    let tip_w = l.px(1.6);
    let tip_x = right - l.px(17.0) - tip_w; // the z's float up in the 17 px after it
    let x1 = tip_x - l.px(1.0);
    let x0 = x1 - inner - 2.0 * (gap + lw);
    // Its own tray at the bar's right end, set off by an etched line; on
    // Windows 98's grey a sunken, lighter tray (like 98's system tray), so
    // the colours read clearly.
    let tray = Rect::new((x0 - l.px(6.0)) as i32, bar.y + l.i(3.0), (bar.right() - l.i(3.0)) - (x0 - l.px(6.0)) as i32, bar.h - l.i(6.0));
    if th.chrome == Chrome::Win98 {
        cv.fill(tray, 0xE4E4E4);
        bevel(cv, tray, true);
    } else {
        let dark = mix(th.bar[0].1, BLACK, 90);
        let light = mix(th.bar[0].1, WHITE, 70);
        cv.fill(Rect::new(tray.x, tray.y, 1, tray.h), dark);
        cv.fill(Rect::new(tray.x + 1, tray.y, 1, tray.h), light);
    }
    bracket(cv, x0, 1.0, top, bot, arm, rad, lw, colour);
    bracket(cv, x1, -1.0, top, bot, arm, rad, lw, colour);
    let mid = (top + bot) / 2.0;
    cv.fill(Rect::new(tip_x as i32, (mid - l.px(2.0)) as i32, tip_w.ceil() as i32, l.i(4.0)), colour);
    let cx = x0 + lw + gap;
    match look {
        BatteryLook::Charging(_) => {
            let (m, t, bb) = (cx + inner / 2.0, top + l.px(1.2), bot - l.px(1.2));
            let h = bb - t;
            let s = l.px(1.0);
            cv.shape(&[(m + 2.6 * s, t), (m - 3.4 * s, t + h * 0.58), (m - 0.3 * s, t + h * 0.58), (m - 2.6 * s, bb), (m + 3.4 * s, t + h * 0.42), (m + 0.3 * s, t + h * 0.42)], colour);
        }
        BatteryLook::Sleepy(shown) => {
            // z's float up and away from the tip, each smaller.
            let zs = [(l.px(9.0), l.px(3.5), l.px(1.0)), (l.px(7.0), l.px(9.0), l.px(-2.5)), (l.px(5.0), l.px(13.5), l.px(-5.5))];
            for (i, &(px, dx, dy)) in zs.iter().enumerate() {
                if shown & (1 << i) != 0 {
                    f.draw(cv, face, px, "z", tip_x + dx, mid + px * 0.33 + dy, colour);
                }
            }
        }
        _ => {
            if let Some(t) = &text {
                f.draw(cv, face, small, t, cx, base, colour);
            }
        }
    }
    tray.x as f32 - l.px(4.0)
}

/// The battery warning's seconds left, while it shows.
fn battery_warning(app: &App, now: u64) -> Option<(Sleepy, u64, usize)> {
    if app.card_warning {
        return Some((Sleepy::Card, 0, 0));
    }
    if app.rest_warning {
        // (Tried from Settings with no reminder set: as if after half an hour.)
        let minutes = if app.break_minutes() == 0 { 30 } else { app.break_minutes() };
        return Some((Sleepy::Break, minutes as u64, hat_frame(now)));
    }
    app.low_sleep_at.filter(|_| app.low_warning).map(|at| (Sleepy::Battery, at.saturating_sub(now).div_ceil(1000), hat_frame(now)))
}

/// Why "Sleepy time" shows: the battery is nearly empty, or it's time for
/// a break from reading.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sleepy {
    Battery,
    Break,
    /// Not sleepy at all: the SD card is out (same window, a card drawn
    /// instead of the hat).
    Card,
}

/// The sleepy nightcap (tools/make_hat.py): frames of colour roles.
static HAT: &[u8] = include_bytes!("../../../assets/sprites/hat.bin");

fn hat_frame(now: u64) -> usize {
    (now / reader_core::app::HAT_FRAME_MS) as usize % HAT[6] as usize
}

/// The hat's colours in each theme, by role (see tools/make_hat.py): cap,
/// lit, shaded; stripe, shaded; fur, shaded; pom-pom, shaded; inside;
/// outline; z's (bright red, like the battery's).
fn hat_palette(th: &Theme) -> [Rgb; 12] {
    let mut p = hat_colours(th);
    // The hat's whites (stripes, fur; a white pom-pom) in light grey: softer
    // on the night than pure white.
    for i in [3, 5, 7] {
        if matches!(p[i], 0xFFFFFF | 0xFFFAF0 | 0xF4F8FD) {
            p[i] = 0xD4D4D4;
            p[i + 1] = 0x9A9A9A;
        }
    }
    p
}

fn hat_colours(th: &Theme) -> [Rgb; 12] {
    match th.name {
        "Windows 98" => [0x000080, 0x0000FF, 0x000040, 0xFFFFFF, 0xC0C0C0, 0xFFFFFF, 0xA0A0A0, 0xFFFF00, 0xA0A000, 0x000000, 0x000000, 0xFF0000],
        "Vista" => [0x1F4E8C, 0x3A7BD5, 0x12305A, 0xF4F8FD, 0xC6D4E6, 0xFFFFFF, 0xB8C6D8, 0xFFD24A, 0xC09020, 0x0B1B28, 0x0B1B28, 0xFF2A2A],
        "Night" => [0xE61E28, 0xFF6464, 0x6E0A14, 0xFFFFFF, 0x969696, 0xFFFFFF, 0x969696, 0xFFFFFF, 0x969696, 0x000000, 0x000000, 0xFF2A2A],
        _ => [0xE87870, 0xF8A496, 0xB0545C, 0xFFFAF0, 0xDCC8BE, 0xFFFAF0, 0xD6BEB4, 0x8CB4D2, 0x6084AA, 0x2E2640, 0x5A3C46, 0xFF2A2A],
    }
}

/// The night behind the hat: black with stars at the left, dithered
/// (4×4 ordered) into the window's grey by `fade` px further right.
fn draw_space(cv: &mut Canvas, area: Rect, k: i32, black_to: i32, fade: i32, panel: Rgb) {
    draw_space_part(cv, area, area, k, black_to, fade, panel);
}

/// Part of the night (`part`, inside `sky`), on the sky's own pixel grid.
fn draw_space_part(cv: &mut Canvas, sky: Rect, part: Rect, k: i32, black_to: i32, fade: i32, panel: Rgb) {
    const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
    let (i0, j0) = ((part.x - sky.x) / k, (part.y - sky.y) / k);
    let (i1, j1) = ((part.right() - sky.x + k - 1) / k, (part.bottom() - sky.y + k - 1) / k);
    for j in j0.max(0)..j1.min(sky.h / k) {
        for i in i0.max(0)..i1.min(sky.w / k) {
            let x = sky.x + i * k;
            let t = ((x - black_to) * 16 / fade.max(1)).clamp(-1, 16);
            let night = t < 0 || (t < 16 && (BAYER[((j & 3) * 4 + (i & 3)) as usize] as i32) >= t);
            let c = if night {
                // A few stars, fixed (a hash of the place); the far ones dim.
                let hsh = ((i as u32).wrapping_mul(73_856_093) ^ (j as u32).wrapping_mul(19_349_663)) % 151;
                match hsh {
                    0 => 0xFFFFFF,
                    1 => 0x808080,
                    _ => BLACK,
                }
            } else {
                panel
            };
            cv.fill(Rect::new(x, sky.y + j * k, k, k), c);
        }
    }
}

/// One frame of the hat at (x, y), each sprite pixel a k×k square, over
/// its background (see-through pixels): the panel colour, or the night.
#[allow(clippy::too_many_arguments)]
fn draw_hat(cv: &mut Canvas, th: &Theme, x: i32, y: i32, k: i32, frame: usize, panel: Rgb, night: Option<(Rect, i32, i32)>) -> Rect {
    let (w, h) = (HAT[7] as usize, HAT[8] as usize);
    let pal = hat_palette(th);
    let area = Rect::new(x, y, w as i32 * k, h as i32 * k);
    match night {
        Some((sky, black_to, fade)) => {
            // Just the part of the sky behind the sprite (same pixels as the whole sky had).
            let a = area.intersect(&sky);
            let (ox, oy) = ((a.x - sky.x) / k * k + sky.x, (a.y - sky.y) / k * k + sky.y);
            draw_space_part(cv, sky, Rect::new(ox, oy, a.right() - ox, a.bottom() - oy), k, black_to, fade, panel);
        }
        None => cv.fill(area, panel),
    }
    let px = &HAT[9 + frame * w * h..9 + (frame + 1) * w * h];
    for (i, &role) in px.iter().enumerate() {
        if role != 0 {
            cv.fill(Rect::new(x + (i % w) as i32 * k, y + (i / w) as i32 * k, k, k), pal[role as usize - 1]);
        }
    }
    area
}

/// The battery warning's place, its shadow included.
/// The night's solid black is 3:4 upright (width to height, in
/// thousandths); the window widens to fit it.
const NIGHT_RATIO: i32 = 750;

/// The warning's widths: the dithered edge, and room for the text.
const NIGHT_FADE: f32 = 44.0;
const WARNING_TEXT: f32 = 118.0;

fn night_solid(l: &Layout, h: i32) -> i32 {
    // The body under the title bar: the window less its edges and title.
    let body_h = h - l.i(3.0) - l.i(21.0);
    body_h * NIGHT_RATIO / 1000
}

fn warning_rect(c: &Ctx) -> Rect {
    let (th, l) = (c.th, c.l);
    let stage = l.word.union(&l.context).intersect(&paper(th, l));
    // Tall, but clear of the progress line and bar below the stage; as
    // wide as the night (in its proportion), its edge and the text need.
    let h = l.i(136.0).min(stage.h - l.i(10.0));
    let w = (l.i(3.0) + night_solid(l, h) + l.i(NIGHT_FADE) + l.i(3.0) + l.i(WARNING_TEXT) + l.i(10.0)).min(stage.w - l.i(12.0));
    Rect::new(stage.cx() as i32 - w / 2, stage.cy() as i32 - h / 2, w + l.i(5.0), h + l.i(5.0))
}

/// "20 min", "1 hour", "1½ hours", "2 h 15 min".
fn minutes(n: u64) -> String {
    match (n / 60, n % 60) {
        (0, m) => format!("{m} min"),
        (1, 0) => String::from("1 hour"),
        (1, 30) => String::from("1½ hours"),
        (h, 0) => format!("{h} hours"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// "Opening" and the book's title, in a small box in the middle of the
/// stage: unobtrusive, but clear that the reader is busy.
fn draw_opening(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, i: u8) -> Rect {
    let (th, l, app) = (c.th, c.l, c.app);
    let stage = l.word.union(&l.context).intersect(&paper(th, l));
    let title = app.library.get(i as usize).map_or("the book", |t| t.as_str());
    let (w, h) = (l.i(210.0).min(stage.w - l.i(20.0)), l.i(46.0));
    let r = Rect::new(stage.cx() as i32 - w / 2, stage.cy() as i32 - h / 2, w, h);
    let win98 = th.chrome == Chrome::Win98;
    let (panel, ink) = if win98 { (0xC0C0C0, BLACK) } else { (th.page, th.text) };
    if win98 {
        cv.fill(r, panel);
        bevel(cv, r, false);
    } else {
        cv.rrect(r, th.radius, Paint::Solid(panel));
        cv.rrect_stroke(r, th.radius, th.dim);
    }
    let x = r.x as f32 + l.px(12.0);
    let max = r.w as f32 - l.px(24.0);
    f.draw_fit(cv, th.ui.0, l.px(11.0), "Opening…", x, r.y as f32 + l.px(17.0), max, th.dim);
    f.draw_fit(cv, th.ui.1, l.px(12.5), title, x, r.y as f32 + l.px(35.0), max, ink);
    r
}

/// + and − beside a paused picture (right side, one above the other), and
/// when zoomed in, a small cross at the bottom left to move around it: it
/// shows for a second after a touch, and works while hidden too.
pub fn zoom_controls(l: &Layout, area: Rect) -> ([Rect; 2], [Rect; 4]) {
    let s = l.i(26.0);
    let x = area.right() - s - l.i(4.0);
    let plus = Rect::new(x, area.cy() as i32 - s - l.i(3.0), s, s);
    let minus = Rect::new(x, area.cy() as i32 + l.i(3.0), s, s);
    let c = l.i(20.0);
    let (cx, cy) = (area.x + l.i(8.0) + c, area.bottom() - l.i(6.0) - c * 2);
    let up = Rect::new(cx, cy - c, c, c);
    let down = Rect::new(cx, cy + c, c, c);
    let left = Rect::new(cx - c, cy, c, c);
    let right = Rect::new(cx + c, cy, c, c);
    ([plus, minus], [up, down, left, right])
}

fn draw_zoom_controls(cv: &mut Canvas, c: &Ctx, area: Rect) {
    let (th, l, app) = (c.th, c.l, c.app);
    let ([plus, minus], pad) = zoom_controls(l, area);
    let win98 = th.chrome == Chrome::Win98;
    let button = |cv: &mut Canvas, r: Rect| {
        if win98 {
            cv.fill(r, 0xC0C0C0);
            bevel(cv, r, false);
        } else {
            cv.rrect(r, th.radius.min(l.px(6.0)), Paint::Solid(mix(th.page, BLACK, 20)));
        }
    };
    let ink = if win98 { BLACK } else { th.text };
    let bar = l.i(10.0).max(3);
    let t = l.i(2.0).max(1);
    for (r, vertical) in [(plus, true), (minus, false)] {
        button(cv, r);
        cv.fill(Rect::new(r.cx() as i32 - bar / 2, r.cy() as i32 - t / 2, bar, t), ink);
        if vertical {
            cv.fill(Rect::new(r.cx() as i32 - t / 2, r.cy() as i32 - bar / 2, t, bar), ink);
        }
    }
    if app.zoom > 1 && c.now < app.dpad_until {
        for (k, r) in pad.into_iter().enumerate() {
            button(cv, r);
            let (cx, cy, a) = (r.cx(), r.cy(), l.px(4.0));
            let tri = match k {
                0 => [(cx, cy - a), (cx + a, cy + a * 0.6), (cx - a, cy + a * 0.6)],
                1 => [(cx, cy + a), (cx - a, cy - a * 0.6), (cx + a, cy - a * 0.6)],
                2 => [(cx - a, cy), (cx + a * 0.6, cy + a), (cx + a * 0.6, cy - a)],
                _ => [(cx + a, cy), (cx - a * 0.6, cy - a), (cx - a * 0.6, cy + a)],
            };
            cv.shape(&tri, ink);
        }
    }
}

/// The SD card, pixel art (see draw_battery_warning for the colours).
const SD_SPRITE: [&str; 44] = [
    "........ooooooooooooooooooooooooooo.",
    ".......oWWDDDDDDDDDDDDDDDDDDDDDDKKKo",
    "......oWWMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    ".....oWWMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "....oWWPRRRRRRRRRRRRRRRRRRRRRRqqKKKo",
    "...oWWMPRRRRRRRRRRRRRRRRRRRRRRqqKKKo",
    "..oWWMMPRYGGgqYGGgqYGGgqYGGgqRqqKKKo",
    ".oWWMMMPRYGGgqYGGgqYGggqYGGgqRqqKKKo",
    "oWWMMMMPRYGggqYGGgqYGGgqYGGgqRqqKKKo",
    "oWLMMMMPRYGGgqYGGgqYGGgqYGGgqRqqKKKo",
    "oWLMMMMPRYGGgqYGggqYGGgqYGGgqRqqKKKo",
    "oWLMMMMPRYGGgqYGGgqYGGgqYGggqRqqKKKo",
    "oWLMMMMPRYgggqYgggqYgggqYgggqRqqKKKo",
    "oWLMMMMPRRRRRRRRRRRRRRRRRRRRRRqqKKKo",
    "oWLMMMMPRRRRRRRRRRRRRRRRRRRRRRqqKKKo",
    "oWLMMMMPqqqqqqqqqqqqqqqqqqqqqqqqKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMKKKLMMMKKLMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMKLMMMMMKLKLMMMMMMMMDDKKKo",
    "oWLMMMMMMMMKKKLMMMKLKLMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMKLMMMKLKLMMMMMMMMDDKKKo",
    "oWLMMMMMMMMKKKLMMMKKLMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMuMMMMMMMDDKKKo",
    "oWLMMMKMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMKMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMKMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMLKMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMuMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "oWLMMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    ".oWLMMMMMMMMMMMMMMMMMMMMMMMMMMDDKKKo",
    "..oWLKKKKKKKKKKKKKKKKKKKKKKKKKDDKKKo",
    "...oooooooooooooooooooooooooooooooo.",
];

/// How much of the warning to draw again.
#[derive(Clone, Copy, PartialEq)]
enum Redraw {
    Window,
    Inside,
    Hat,
}

/// "Sleepy time": a small window over the reading screen, in the theme's
/// window style (Windows 98: grey, bevelled), a nightcap turning beside the
/// text: the battery's seconds left, or a break after so long reading. A
/// touch or key closes it (the battery's countdown goes on).
#[allow(clippy::too_many_arguments)]
fn draw_battery_warning(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, why: Sleepy, n: u64, frame: usize, redraw: Redraw) -> Rect {
    let (th, l) = (c.th, c.l);
    let r = warning_rect(c);
    let r = Rect::new(r.x, r.y, r.w - l.i(5.0), r.h - l.i(5.0));
    let win98 = th.chrome == Chrome::Win98;
    let (panel, ink) = if win98 { (0xC0C0C0, BLACK) } else { (th.page, th.text) };
    let title_h = l.i(18.0);
    let bar = Rect::new(r.x + l.i(3.0), r.y + l.i(3.0), r.w - l.i(6.0), title_h);
    let k = (l.px(1.0).round() as i32).max(1);
    // The text flush right; the hat on a starry night filling the left,
    // dithered into the window's grey just before the text;
    // OK under the text's right end, with some air above it.
    // (Short lines, like an old dungeon game's dialog box.)
    let lines: Vec<String> = match why {
        Sleepy::Battery => [String::from("Battery almost empty."), format!("Sleeping in {n} s,"), String::from("your place is kept."), String::from("Plug in to read on.")].into(),
        Sleepy::Card => [String::from("The SD card is out."), String::from("Put it back to go on"), String::from("reading; your place"), String::from("is kept."), String::from("Tap: another book.")].into(),
        Sleepy::Break => [String::from("Time for a pause?"), format!("You've done {}", minutes(n)), String::from("of reading."), String::from("Your place is kept,"), String::from("rest your eyes.")].into(),
    };
    let right = r.right() as f32 - l.px(10.0);
    let widths: Vec<f32> = lines.iter().map(|t| f.measure(th.ui.0, l.px(11.5), t)).collect();
    // The text's left edge: after the night and its dithered edge (or, on a
    // narrow screen, wherever the longest line needs it).
    let solid_w = night_solid(l, r.h);
    let text_left = (r.x + l.i(3.0) + solid_w + l.i(NIGHT_FADE) + l.i(3.0)).min((right - widths.iter().copied().fold(0.0, f32::max)) as i32);
    let line = if lines.len() > 4 { l.px(13.5) } else { l.px(14.5) };
    let lines_top = bar.bottom() as f32 + l.px(10.0);
    let fade = l.i(NIGHT_FADE);
    let body = Rect::new(r.x + l.i(3.0), bar.bottom(), text_left - l.i(3.0) - (r.x + l.i(3.0)), r.bottom() - l.i(3.0) - bar.bottom());
    // The hat in the middle of the night's solid black (left of the
    // dithered edge), by the hat itself: in its frame it sits at (15, 26.5),
    // room left above and right for the z's.
    let solid = text_left - l.i(3.0) - fade - body.x;
    let hat = (body.x + solid / 2 - 15 * k, body.y + body.h / 2 - (26.5 * k as f32) as i32);
    let night = Some((body, text_left - l.i(3.0) - fade, fade));
    if redraw == Redraw::Hat {
        if why == Sleepy::Card {
            return Rect::default();
        }
        return draw_hat(cv, th, hat.0, hat.1, k, frame, panel, night);
    }
    if redraw == Redraw::Window {
        // A shadow, then the window (drawn once: its smoothed edges can't
        // be drawn over themselves).
        cv.rrect(Rect::new(r.x + l.i(4.0), r.y + l.i(4.0), r.w, r.h), th.radius, Paint::Solid(mix(th.page, BLACK, 70)));
        if win98 {
            cv.fill(r, panel);
            bevel(cv, r, false);
        } else {
            cv.rrect(r, th.radius, Paint::Solid(panel));
            cv.rrect_stroke(r, th.radius, th.dim);
        }
    } else {
        // Again (the seconds): only the inside, which is all square.
        cv.fill(Rect::new(bar.x, bar.y, bar.w, r.h - l.i(6.0)), panel);
    }
    if win98 {
        cv.fill(bar, 0x808080); // grey, like an inactive 98 title (no blue)
    } else {
        cv.paint_rect(bar, Paint::Vertical(th.bar));
    }
    let title_ink = if win98 { WHITE } else { th.bar_text };
    let title = if why == Sleepy::Card { "SD card" } else { "Sleepy time" };
    f.draw_fit(cv, th.ui.1, l.px(12.0), &up(th, title), bar.x as f32 + l.px(6.0), bar.cy() + l.px(4.3), bar.w as f32 - l.px(12.0), title_ink);
    if why == Sleepy::Card {
        // An SD card in pixel art, like an old relic: lit low and hard from
        // the left, its gold contacts set in red gum.
        let k = (l.px(1.0).round() as i32).max(1);
        let (w, h) = (SD_SPRITE[0].len() as i32 * k, SD_SPRITE.len() as i32 * k);
        let x = body.x + (text_left - l.i(6.0) - body.x - w) / 2;
        let y = body.y + (body.h - h) / 2;
        for (j, row) in SD_SPRITE.iter().enumerate() {
            for (i, ch) in row.bytes().enumerate() {
                // An old relic in low light from the left: dark iron, tarnished
                // gold set in red gum, a little rust.
                let colour = match ch {
                    b'o' => 0x0A0A0C,
                    b'W' => 0xB2B0A8,
                    b'L' => 0x767470,
                    b'M' => 0x464648,
                    b'D' => 0x303032,
                    b'K' => 0x18181A,
                    b'Y' => 0xE2BE68,
                    b'G' => 0xA07A28,
                    b'g' => 0x543C12,
                    b'P' => 0xAA2E26,
                    b'R' => 0x701414,
                    b'q' => 0x340808,
                    b'u' => 0x623A1E,
                    _ => continue,
                };
                cv.fill(Rect::new(x + i as i32 * k, y + j as i32 * k, k, k), colour);
            }
        }
    } else if let Some((sky, black_to, fade)) = night {
        draw_space(cv, sky, k, black_to, fade, panel);
    }
    if why != Sleepy::Card {
        draw_hat(cv, th, hat.0, hat.1, k, frame, panel, night);
    }
    for (n, t) in lines.iter().enumerate() {
        f.draw(cv, th.ui.0, l.px(11.5), t, right - widths[n], lines_top + l.px(11.0) + n as f32 * line, ink);
    }
    // Under the text's right end: "OK" (the battery: any touch closes
    // it), or "OK…" and "Continue" (the break: stay paused, or read on).
    let [ok, go_on] = warning_buttons(c);
    let buttons: &[(Rect, &str)] = match why {
        Sleepy::Battery => &[(go_on, "OK")],
        Sleepy::Card => &[], // no button: it goes when the card is back (a tap: another book)
        Sleepy::Break => &[(ok, "OK…"), (go_on, "Continue")],
    };
    for &(b, label) in buttons {
        if win98 {
            cv.fill(b, panel);
            bevel(cv, b, false);
        } else {
            cv.rrect(b, th.radius.min(l.px(6.0)), Paint::Solid(th.mark));
        }
        let ink = if win98 { BLACK } else { th.mark_text };
        let tw = f.measure(th.ui.0, l.px(11.5), label);
        f.draw(cv, th.ui.0, l.px(11.5), label, b.cx() - tw / 2.0, b.cy() + l.px(4.0), ink);
    }
    Rect::new(r.x, r.y, r.w + l.i(5.0), r.h + l.i(5.0))
}

/// The warning's buttons, under the text's right end: [left, right] (the
/// battery's single "OK" is the right one; the break's "OK…", "Continue").
fn warning_buttons(c: &Ctx) -> [Rect; 2] {
    let l = c.l;
    let r = warning_rect(c);
    let r = Rect::new(r.x, r.y, r.w - l.i(5.0), r.h - l.i(5.0));
    let right = r.right() - l.i(10.0);
    let (y, h) = (r.bottom() - l.i(26.0), l.i(17.0));
    let go_on = Rect::new(right - l.i(66.0), y, l.i(66.0), h);
    let ok = Rect::new(go_on.x - l.i(8.0) - l.i(46.0), y, l.i(46.0), h);
    [ok, go_on]
}

fn draw_header(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    let r = l.header;
    match th.chrome {
        Chrome::Vista => {
            // Aero: the aurora shows through the glass title area.
            cv.paint_rect(r, Paint::Vertical(&[(0, 0x6F9CC4), (110, 0x3E6E99), (255, 0x234A72)]));
            cv.clip(r);
            cv.glow(r.w as f32 * 0.85, r.y as f32 - 6.0, r.w as f32 * 0.35, l.px(26.0), 0x2A7FC0, 140);
            cv.glow(r.w as f32 * 0.25, r.bottom() as f32 + 4.0, r.w as f32 * 0.3, l.px(22.0), 0x3AA86B, 90);
            cv.unclip();
            cv.fill(Rect::new(0, r.y, r.w, 1), 0xA9C6E2);
            cv.fill(Rect::new(0, r.bottom() - 1, r.w, 1), 0x0B1B28);
        }
        _ => bar_bg(cv, th, r, false),
    }
    if th.chrome == Chrome::Win98 {
        bevel(cv, r, false); // a raised panel, like 98's window parts
    }
    let title_c = match th.chrome {
        Chrome::Vista | Chrome::Win98 => WHITE,
        _ => th.bar_text,
    };
    // The four menu buttons, top-left: Settings, Book, Library, Text.
    let hb = header_buttons(l);
    for (k, b) in hb.iter().enumerate() {
        draw_menu_button(cv, c, b, k, false, app.lit(c.now) == Some(b.hit));
    }
    let x = hb[3].rect.right() as f32 + l.px(8.0);
    let base = r.cy() + l.px(4.5);
    // Battery, top-right; a message showing takes its place for a moment.
    let mut right = r.w as f32 - l.px(8.0);
    let small = l.px(11.0);
    match app.battery {
        _ if app.toast().is_some() => {}
        Some(b) => right = draw_battery(f, cv, c, b, right),
        None => {
            let txt = up(th, "USB");
            right -= f.measure(th.ui.0, small, &txt);
            f.draw(cv, th.ui.0, small, &txt, right, base, title_c);
        }
    }
    right -= l.px(8.0);
    // The highlight dot steps aside while a message shows, like the battery.
    if app.screen == Screen::Page && app.toast().is_none() {
        // The highlight dot: a ring when off, filled when on.
        let hb = highlight_button(l);
        let (cx, cy, rad) = (hb.rect.cx(), hb.rect.cy(), hb.rect.w as f32 / 2.0);
        if app.lit(c.now) == Some(Hit::Highlight) {
            cv.circle(cx, cy, rad + l.px(3.0), Paint::Solid(mix(th.bar[0].1, title_c, 60)));
        }
        cv.ring(cx, cy, rad - 1.0, l.px(1.6), title_c);
        if app.settings.highlight {
            cv.circle(cx, cy, rad - l.px(4.5), Paint::Solid(title_c));
        }
        right = right.min(hb.hit_rect.x as f32 - l.px(2.0));
    }
    // Messages take the title's place for a moment, then the title returns.
    if app.toast().is_some() {
        draw_toast(f, cv, c, Rect::new(x as i32, r.y, (right - x) as i32, r.h));
        return;
    }
    let title = up(th, &header_title(app));
    let px = l.px(12.5);
    f.draw_fit(cv, th.ui.1, px, &title, x, base, right - x, title_c);
}

// ------------------------------------------------------------------ word

fn word_px(c: &Ctx) -> f32 {
    c.l.px(WORD_PX[c.app.settings.size.min(2) as usize])
}

/// Baseline that centres the word vertically in its area.
fn word_baseline(f: &mut Fonts, c: &Ctx) -> f32 {
    let m = f.line(family(c.app.settings.font).face(Style::PLAIN), word_px(c));
    // A table moves the word up for the whole table; a figure reference
    // keeps it where it is (the figure goes below), so the eye stays put.
    let up = table_below(c.app).is_some() || (c.app.settings.pacing.figure_up && figure_below(c.app).is_some());
    let cy = if up { table_zones(c).0.cy() } else { c.l.word.cy() };
    cy + (m.ascent - m.descent) / 2.0
}

/// Tables: Below the word, in word or phrase mode: the table being read
/// and the cell.
fn table_below(app: &App) -> Option<(&reader_core::book::Table, usize)> {
    if app.settings.pacing.table_flash || app.screen != Screen::Reading || !matches!(app.settings.mode(), Mode::Word | Mode::Phrase) {
        return None;
    }
    app.reader.book.cell_at(app.reader.shown().start)
}

/// A reference to a figure ("see figure 11") on screen, in word or phrase
/// mode: the picture word it points to (shown below the word).
fn figure_below(app: &App) -> Option<usize> {
    if app.screen != Screen::Reading || !matches!(app.settings.mode(), Mode::Word | Mode::Phrase) {
        return None;
    }
    let b = &app.reader.book;
    app.reader.shown().find_map(|i| b.figure_ref(i))
}

/// The stage is split (word on top, a table or a figure below).
fn split_below(app: &App) -> bool {
    table_below(app).is_some() || figure_below(app).is_some()
}

/// The stage split for a table: the word on top, the table filling the rest.
fn table_zones(c: &Ctx) -> (Rect, Rect) {
    let (th, l) = (c.th, c.l);
    let stage = Rect::new(l.word.x, l.word.y, l.word.w, l.context.bottom() - l.word.y).intersect(&paper(th, l));
    let top = (stage.h as f32 * 0.42) as i32;
    (Rect::new(stage.x, stage.y, stage.w, top), Rect::new(stage.x, stage.y + top, stage.w, stage.h - top))
}

/// A referenced figure's place: under the word (left where it always is)
/// down to the bottom of the stage.
fn figure_zone(c: &Ctx) -> Rect {
    let (th, l) = (c.th, c.l);
    let stage = Rect::new(l.word.x, l.word.y, l.word.w, l.context.bottom() - l.word.y).intersect(&paper(th, l));
    let top = (l.word.cy() + word_px(c) * 0.55) as i32;
    Rect::new(stage.x, top, stage.w, stage.bottom() - top)
}

/// The table below the word, stretched to fill its zone: header rows
/// shaded, the cell being read in amber, every cell's text small. A table
/// taller than the zone keeps its header and shows the rows around the
/// current one.
fn draw_table_below(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, zone: Rect, t: &reader_core::book::Table, cell: usize) {
    let (th, l, app) = (c.th, c.l, c.app);
    let book = &app.reader.book;
    let area = Rect::new(zone.x + l.i(6.0), zone.y + l.i(2.0), zone.w - l.i(12.0), zone.h - l.i(6.0));
    let (_, row, _) = t.cells[cell];
    let (rows, cols, header) = (t.rows as i32, t.cols.max(1) as i32, (t.header as i32).min(t.rows as i32));
    let fit = ((area.h as f32 / l.px(14.0)) as i32).max(header + 1);
    // Rows shown: the header, then a window of the others around the current.
    let body = (fit - header).min(rows - header).max(0);
    let first = (row as i32 - body / 2).clamp(header, (rows - body).max(header));
    let shown: Vec<i32> = (0..header).chain(first..first + body).collect();
    let rh = (area.h / shown.len().max(1) as i32).min(l.i(28.0));
    let px = l.px(11.0).min(rh as f32 * 0.62);
    // Columns as wide as their text wants, stretched to fill the width.
    let text = |k: usize| book.cell_text(t, k);
    let mut want = alloc::vec![l.px(24.0); cols as usize];
    for (k, &(_, r, col)) in t.cells.iter().enumerate() {
        if shown.contains(&(r as i32)) {
            let face = if (r as i32) < header { th.ui.1 } else { th.ui.0 };
            let w = f.measure(face, px, &text(k)) + l.px(10.0);
            want[col as usize] = want[col as usize].max(w.min(area.w as f32 * 0.6));
        }
    }
    let total: f32 = want.iter().sum();
    let mut xs = alloc::vec![area.x];
    for w in &want {
        let last = *xs.last().unwrap();
        xs.push(last + (w / total * area.w as f32) as i32);
    }
    *xs.last_mut().unwrap() = area.right();
    let y0 = area.y;
    let (hi, hi_text) = marker_colour(th);
    let line = mix(th.page, th.text, 120);
    let gh = rh * shown.len() as i32;
    for (k, &(_, r, col)) in t.cells.iter().enumerate() {
        let Some(slot) = shown.iter().position(|&s| s == r as i32) else { continue };
        let box_ = Rect::new(xs[col as usize], y0 + slot as i32 * rh, xs[col as usize + 1] - xs[col as usize], rh);
        let head = (r as i32) < header;
        let (fill, ink) = if k == cell {
            (Some(hi), hi_text)
        } else if head {
            (Some(mix(th.page, th.text, 35)), th.text)
        } else {
            (None, th.text)
        };
        if let Some(fc) = fill {
            cv.fill(box_.inset(1, 1), fc);
        }
        let face = if head { th.ui.1 } else { th.ui.0 };
        f.draw_fit(cv, face, px, &text(k), box_.x as f32 + l.px(4.0), box_.cy() + px * 0.36, box_.w as f32 - l.px(8.0), ink);
    }
    // The grid: outer frame and the lines between rows and columns.
    for slot in 0..=shown.len() as i32 {
        cv.fill(Rect::new(area.x, y0 + slot * rh, area.w, 1), line);
    }
    for &x in &xs {
        cv.fill(Rect::new(x.min(area.right() - 1), y0, 1, gh + 1), line);
    }
    // Rows left out above or below the window: a short dashed edge says so.
    let more = mix(th.page, th.text, 80);
    if first > header {
        for x in (area.x..area.right()).step_by(6) {
            cv.fill(Rect::new(x, y0 + header * rh - 2, 3, 1), more);
        }
    }
    if first + body < rows {
        for x in (area.x..area.right()).step_by(6) {
            cv.fill(Rect::new(x, y0 + gh + 2, 3, 1), more);
        }
    }
}

/// Draws the word (or phrase), centred; returns the box it covers.
fn draw_word(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) -> Rect {
    let (th, l, app) = (c.th, c.l, c.app);
    let book = &app.reader.book;
    let p = paper(th, l);
    if book.is_empty() {
        let s = up(th, "No book loaded");
        let w = f.measure(th.ui.0, l.px(14.0), &s);
        f.draw(cv, th.ui.0, l.px(14.0), &s, p.cx() - w / 2.0, l.word.cy(), th.dim);
        return l.word.intersect(&p);
    }
    if let Screen::Line { .. } = app.screen {
        clear(cv, th, l, l.word);
        draw_line(f, cv, c);
        return l.word.intersect(&p);
    }
    let mode = app.settings.mode();
    let shown = app.reader.shown();
    if mode != Mode::Ticker && shown.len() == 1 && book.is_image(book.word(shown.start).unwrap()) {
        // A picture: it gets the whole stage (word and context areas),
        // except, inside a list, the margin where the list's markers stay.
        let stage = Rect::new(l.word.x, l.word.y, l.word.w, l.context.bottom() - l.word.y).intersect(&p);
        clear(cv, th, l, stage);
        let in_list = book.list_at(shown.start);
        let area = match in_list {
            Some((list, _)) => {
                let margin = list_margin(l, list) - (stage.x - p.x);
                Rect::new(stage.x + margin, stage.y, stage.w - margin, stage.h)
            }
            None => stage,
        };
        if let Some((list, item)) = in_list {
            draw_list_column(f, cv, c, list, item);
        }
        let w = book.word(shown.start).unwrap();
        match book.image_of(w) {
            Some(img) if app.zoom > 1 && !app.reader.is_playing() => {
                // Zoomed in: the part around `pan` of the sharper copy (or of
                // the picture itself when the book has none).
                let sharp = book.sharp_of(w);
                let src = sharp.as_deref().unwrap_or(&img);
                let (sw, sh) = (src.w as u32, src.h as u32);
                let (vw, vh) = ((sw / app.zoom as u32).max(1), (sh / app.zoom as u32).max(1));
                let cx = (app.pan.0 as u32 * sw / 1000).clamp(vw / 2, sw - vw / 2);
                let cy = (app.pan.1 as u32 * sh / 1000).clamp(vh / 2, sh - vh / 2);
                cv.image_part(area.inset(l.i(10.0), l.i(4.0)), src.w, src.h, &src.px, (cx - vw / 2, cy - vh / 2, vw, vh));
                draw_zoom_controls(cv, c, area);
            }
            Some(img) => {
                cv.image(area.inset(l.i(10.0), l.i(4.0)), img.w, img.h, &img.px);
                if !app.reader.is_playing() {
                    draw_zoom_controls(cv, c, area);
                }
                if !app.reader.is_playing() {
                    if let Some(text) = book.caption(shown.start) {
                        draw_caption(f, cv, c, area, text);
                    }
                }
            }
            None => {
                let msg = up(th, "[figure missing]");
                let w = f.measure(th.ui.0, l.px(13.0), &msg);
                f.draw(cv, th.ui.0, l.px(13.0), &msg, area.cx() - w / 2.0, area.cy(), th.dim);
            }
        }
        return stage;
    }
    if app.grid_flash(c.now) {
        if let Some((t, cell)) = book.cell_at(shown.start) {
            let area = l.word.intersect(&p);
            clear(cv, th, l, area);
            draw_grid(cv, c, area, t, cell);
            return area;
        }
    }
    if mode == Mode::Ticker {
        // Only the strip the line of text occupies is redrawn each frame.
        let band = ticker_band(f, c).intersect(&l.word.intersect(&p));
        clear(cv, th, l, band);
        draw_ticker(f, cv, c);
        return band;
    }
    let fam = family(app.settings.font);
    // Parentheses as side marks: brackets leave the words and sit at the
    // screen's edges while the reader is inside ( … ).
    let side_marks = app.settings.brackets && app.reader.shown().any(|i| book.word(i).is_some_and(|w| w.style.bracketed()));
    let mut words: Vec<(String, Face, bool)> = app
        .reader
        .shown()
        .map(|i| {
            let w = book.word(i).unwrap();
            let t = book.text_of(w);
            let t = if side_marks { t.replace(reader_core::book::OPENERS, "").replace(reader_core::book::CLOSERS, "").replace(['“', '”', '"'], "") } else { String::from(t) };
            (t, fam.face(w.style), w.style.heading())
        })
        .filter(|(t, _, _)| !t.is_empty())
        .collect();
    if words.is_empty() {
        return l.word.intersect(&p);
    }
    // A long word in two flashes, only if it really doesn't fit with its
    // recognition letter on the fixation point (otherwise it stays whole for
    // both halves of its time, which looks the same as one flash).
    if let (Some(second), 1) = (app.reader.split_part(), words.len()) {
        let (s, face, _) = &words[0];
        let px = word_px(c);
        let x0 = fixation_x(p) - recognition_x(f, *face, px, s);
        let fits = x0 >= p.x as f32 + l.px(8.0) && x0 + f.measure(*face, px, s) <= p.right() as f32 - l.px(8.0);
        if !fits {
            if let Some((a, b)) = reader_core::book::split_long(s) {
                words[0].0 = if second { b } else { a };
            }
        }
    }
    let heading = words.iter().any(|w| w.2);
    // One size per mode, never changing from flash to flash (Spritz,
    // OpenSpritz and Jetzt never resize; resizing reads as jumping).
    let phrase = mode == Mode::Phrase;
    let mut px = word_px(c) * if phrase { PHRASE_SCALE } else { 1.0 };
    let measure = |f: &mut Fonts, px: f32| -> f32 {
        let space = f.measure(words[0].1, px, " ");
        words.iter().map(|(s, face, _)| f.measure(*face, px, s)).sum::<f32>() + space * (words.len() - 1) as f32
    };
    let mut total = measure(f, px);
    // Side marks take the edges; words stay clear of them.
    let margin = if side_marks { word_px(c) * 0.75 } else { l.px(8.0) };
    let room = p.w as f32 - 2.0 * margin;
    if total > room {
        // Only a word or group wider than the whole page shrinks.
        px *= room / total;
        total = measure(f, px);
    }
    let fix = fixation_x(p);
    let x0 = if app.settings.position == 0 {
        // Centred: the word or group in the middle of the page.
        p.cx() - total / 2.0
    } else if !phrase && words.len() == 1 {
        // A single word: its optimal recognition letter sits on the fixation
        // point (Spritz patent US9483109: 2nd letter of 2–5, 3rd of 6–9,
        // 4th of 10–13), so the eye never moves.
        let (s, face, _) = &words[0];
        fix - recognition_x(f, *face, px, s)
    } else {
        // A group starts a fixed few letters before the fixation point: the
        // eye takes in ~4 letters left of where it rests and ~15 right
        // (McConkie & Rayner), so the group's start never jumps (the
        // original e-reader's reason for a fixed left edge).
        fix - f.measure(words[0].1, px, "abcd") * 0.875
    };
    // Rarely a long group runs past the right edge: it starts further left.
    let x0 = x0.min(p.right() as f32 - margin - total).max(p.x as f32 + margin);
    let base = word_baseline(f, c);
    let m = f.line(fam.face(Style::PLAIN), px);
    let colour = if heading { th.heading } else { th.text };
    let mut x = x0;
    cv.clip(l.word.intersect(&p));
    let space = f.measure(words[0].1, px, " ");
    for (s, face, _) in &words {
        x += f.draw(cv, *face, px, s, x, base, colour) + space;
    }
    // (Blinked off for the end of the closing word's breath: a new aside
    // after it reads as a new phrase.)
    if side_marks && !app.aside_blink(c.now) {
        let face = fam.face(Style::PLAIN);
        let bpx = word_px(c) * 1.15;
        let inset = l.px(5.0);
        let (open, close) = reader_core::book::bracket_pair(book, app.reader.pos());
        // In a list the opening mark sits after the column of markers.
        let left = match book.list_at(app.reader.pos()) {
            Some((list, _)) => p.x as f32 + list_margin(l, list) as f32,
            None => p.x as f32 + inset,
        };
        f.draw(cv, face, bpx, open, left, base, th.dim);
        let rw = f.measure(face, bpx, close);
        f.draw(cv, face, bpx, close, p.right() as f32 - inset - rw, base, th.dim);
    }
    // Chapter titles: bold (from the markup) and the heading colour. No ornaments.
    cv.unclip();
    if app.settings.guides && !split_below(app) {
        // (Not over a table below the word: the table shows the place.)
        // From the reading size, not this word's: a long word drawn smaller
        // must not move the lines (the old ones would stay beside the new).
        let g = f.line(fam.face(Style::PLAIN), word_px(c) * if phrase { PHRASE_SCALE } else { 1.0 });
        draw_guides(cv, c, base, g.ascent, g.descent);
    }
    // In a list: its bullets or numbers down the left margin.
    let mut column = book.list_at(shown.start).map(|(list, item)| draw_list_column(f, cv, c, list, item)).unwrap_or_default();
    // A table below the word: the bottom of the stage is the table.
    if let Some((t, cell)) = table_below(app) {
        let zone = table_zones(c).1;
        clear(cv, th, l, zone);
        draw_table_below(f, cv, c, zone, t, cell);
        column = column.union(&zone);
    } else if let Some(pic) = figure_below(app) {
        // A reference to a figure: the figure below the word, which stays
        // in its usual place.
        let zone = if app.settings.pacing.figure_up { table_zones(c).1 } else { figure_zone(c) };
        clear(cv, th, l, zone);
        if let Some(img) = book.image_of(book.word(pic).unwrap()) {
            cv.image(zone.inset(l.i(4.0), l.i(2.0)), img.w, img.h, &img.px);
        }
        column = column.union(&zone);
    }
    let top = base - m.ascent - l.px(3.0);
    let pad = l.px(3.0);
    if side_marks {
        // The marks sit at the edges: the whole strip is this frame's box.
        let tall = word_px(c) * 1.15;
        return Rect::new(p.x, (base - tall) as i32, p.w, (tall * 1.4) as i32).intersect(&l.word.intersect(&p)).union(&column);
    }
    Rect::new((x0 - pad) as i32, top as i32, (total + 2.0 * pad) as i32 + 1, (m.ascent + m.descent + l.px(6.0)) as i32 + 1)
        .intersect(&l.word.intersect(&p))
        .union(&column)
}

/// How far from the page's left edge a list's column of markers reaches:
/// guide lines and pictures start after it.
fn list_margin(l: &Layout, list: &reader_core::book::List) -> i32 {
    l.i(if list.numbered() { 34.0 } else { 24.0 } + list.depth() as f32 * LIST_STEP)
}

/// The highlight for the current list item and table cell: a clear amber,
/// like a warning light, darker on dark themes.
fn marker_colour(th: &Theme) -> (Rgb, Rgb) {
    if th.light_on_dark { (0xB8860B, 0x1A1400) } else { (0xF5C542, 0x1A1400) }
}

/// A list's markers down the left margin, one per item (a window around
/// the current one when there are many); the current item's marker is lit
/// in the colour of the title-bar messages. Returns the area drawn.
fn draw_list_column(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, list: &reader_core::book::List, item: usize) -> Rect {
    let (th, l) = (c.th, c.l);
    let p = paper(th, l);
    // The whole side, from the top of the word area to the bottom of the
    // sentence area (when paused the sentence starts after the column).
    let area = Rect::new(l.word.x, l.word.y, l.word.w, l.context.bottom() - l.word.y).intersect(&p);
    // The whole height of the left border, the markers spread evenly over
    // it (at most a comfortable step apart); a list too long even packed
    // tight shows a window of markers around the current one.
    let room = area.h as f32 - l.px(8.0);
    let n = list.items.len();
    let tight = if list.numbered() { l.px(12.0) } else { l.px(8.0) };
    let fit = ((room / tight) as usize).max(1);
    let shown = n.min(fit);
    let row = (room / shown as f32).min(l.px(20.0));
    let first = item.saturating_sub(shown / 2).min(n - shown);
    // Numbers as text; bullets as shapes by level (dot, ring, square), so
    // nested items read at a glance. Nested items step to the right.
    let numbered = list.numbered();
    let px = l.px(11.0).min(row * 0.9);
    let (hi, hi_text) = marker_colour(th);
    let widest = if numbered {
        (first..first + shown).map(|k| f.measure(th.ui.1, px, &list.items[k].1)).fold(0.0f32, f32::max).max(l.px(8.0))
    } else {
        l.px(6.0)
    };
    let w = widest + l.px(10.0);
    let step = l.px(LIST_STEP);
    let x = p.x as f32 + l.px(5.0);
    let y0 = area.cy() - shown as f32 * row / 2.0;
    for (k, idx) in (first..first + shown).enumerate() {
        let lv = list.levels.get(idx).copied().unwrap_or(0);
        let xi = x + lv as f32 * step;
        let cy = y0 + (k as f32 + 0.5) * row;
        let current = idx == item;
        if current {
            let r = Rect::new(xi as i32, (cy - row * 0.42) as i32, w as i32, (row * 0.84) as i32);
            cv.fill(r, hi);
            if th.chrome == Chrome::Win98 {
                bevel(cv, r, true);
            }
        }
        let ink = if current { hi_text } else { th.dim };
        if numbered {
            let s = &list.items[idx].1;
            let face = if current { th.ui.1 } else { th.ui.0 };
            let tw = f.measure(face, px, s);
            f.draw(cv, face, px, s, xi + (w - tw) / 2.0, cy + px * 0.36, ink);
        } else {
            let (cx, r) = (xi + w / 2.0, (row * 0.2).clamp(l.px(1.6), l.px(3.2)));
            match lv {
                0 => cv.circle(cx, cy, r, Paint::Solid(ink)),
                1 => cv.ring(cx, cy, r, l.px(1.2), ink),
                _ => cv.fill(Rect::new((cx - r * 0.85) as i32, (cy - r * 0.85) as i32, (r * 1.7) as i32, (r * 1.7) as i32), ink),
            }
        }
    }
    let width = w + list.depth() as f32 * step;
    Rect::new(x as i32 - 1, (y0 - 2.0) as i32, width as i32 + 3, (shown as f32 * row + 4.0) as i32).intersect(&area)
}

/// How far each nesting level steps to the right in a list's column.
const LIST_STEP: f32 = 7.0;

/// A table's shape, flashed before each cell: its grid of boxes, header
/// rows shaded, the cell about to be read filled in the message colour.
/// Many rows: a window of rows around the current one.
fn draw_grid(cv: &mut Canvas, c: &Ctx, area: Rect, t: &reader_core::book::Table, cell: usize) {
    let th = c.th;
    let (_, row, col) = t.cells[cell];
    let cols = t.cols.max(1) as i32;
    let rows_shown = (t.rows as i32).clamp(1, 8);
    let first = (row as i32 - rows_shown / 2).clamp(0, (t.rows as i32 - rows_shown).max(0));
    let cw = ((area.w as f32 * 0.8) / cols as f32).min(c.l.px(46.0)) as i32;
    let ch = ((area.h as f32 * 0.8) / rows_shown as f32).min(c.l.px(22.0)) as i32;
    let (gw, gh) = (cw * cols, ch * rows_shown);
    let x0 = area.x + (area.w - gw) / 2;
    let y0 = area.y + (area.h - gh) / 2;
    let line = mix(th.page, th.text, 150);
    for r in 0..rows_shown {
        for k in 0..cols {
            let box_ = Rect::new(x0 + k * cw, y0 + r * ch, cw + 1, ch + 1);
            let rr = first + r;
            if rr == row as i32 && k == col as i32 {
                cv.fill(box_.inset(1, 1), marker_colour(th).0);
            } else if rr < t.header as i32 {
                cv.fill(box_.inset(1, 1), mix(th.page, th.text, 40));
            }
            cv.fill(Rect::new(box_.x, box_.y, box_.w, 1), line);
            cv.fill(Rect::new(box_.x, box_.bottom() - 1, box_.w, 1), line);
            cv.fill(Rect::new(box_.x, box_.y, 1, box_.h), line);
            cv.fill(Rect::new(box_.right() - 1, box_.y, 1, box_.h), line);
        }
    }
}

/// Phrase and ticker text size relative to the single-word size.
const PHRASE_SCALE: f32 = 0.62;

/// Where the Description button sits on a picture (bottom right).
fn caption_button_rect(l: &Layout, area: Rect, f: &mut Fonts, th: &Theme) -> Rect {
    let label_w = f.measure(th.ui.1, l.px(11.0), "Description");
    let (w, h) = ((label_w + l.px(16.0)) as i32, l.i(20.0));
    Rect::new(area.right() - w - l.i(6.0), area.bottom() - h - l.i(4.0), w, h)
}

/// A picture's description over its lower part (when turned on), and the
/// button that shows or hides it.
fn draw_caption(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, area: Rect, text: &str) {
    let (th, l, app) = (c.th, c.l, c.app);
    let pill = caption_button_rect(l, area, f, th);
    if app.settings.captions {
        // Wrap to the full width, at most four lines, on a band of page colour.
        let px = l.px(12.0);
        let face = family(app.settings.font).face(Style::PLAIN);
        let max_w = area.w as f32 - l.px(16.0);
        let space = f.measure(face, px, " ");
        let mut lines: Vec<String> = alloc::vec![String::new()];
        let mut lw = 0.0;
        for word in text.split_whitespace() {
            let word = word.trim_matches('*');
            let ww = f.measure(face, px, word);
            if lw + ww > max_w && !lines.last().unwrap().is_empty() {
                lines.push(String::new());
                lw = 0.0;
            }
            let line = lines.last_mut().unwrap();
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            lw += ww + space;
        }
        if lines.len() > 4 {
            lines.truncate(4);
            lines[3].push('…');
        }
        let lh = l.px(15.0);
        let band_h = (lh * lines.len() as f32 + l.px(10.0)) as i32 + pill.h + l.i(6.0);
        let band = Rect::new(area.x + l.i(4.0), area.bottom() - band_h - l.i(2.0), area.w - l.i(8.0), band_h);
        // The theme's own panel: Windows 98 gets its pale-yellow tooltip.
        let text_c = if th.chrome == Chrome::Win98 {
            cv.fill(band, BLACK);
            cv.fill(band.inset(1, 1), 0xFFFFE1);
            BLACK
        } else {
            button(cv, th, l, band, Kind::Row, false)
        };
        let (face, tpx) = if th.chrome == Chrome::Win98 { (th.ui.0, l.px(11.5)) } else { (face, px) };
        for (k, line) in lines.iter().enumerate() {
            let y = band.y as f32 + l.px(5.0) + lh * (k as f32 + 0.78);
            f.draw(cv, face, tpx, line, band.x as f32 + l.px(8.0), y, text_c);
        }
    }
    // The button, in the theme's style (pushed in while the description shows).
    let on = app.settings.captions;
    let pressed = app.lit(c.now) == Some(Hit::Caption);
    let c = button(cv, th, l, pill, Kind::Row, on || pressed);
    let label = up(th, if on { "Hide" } else { "Description" });
    let lw = f.measure(th.ui.1, l.px(11.0), &label);
    let off = if th.chrome == Chrome::Win98 && on { 1.0 } else { 0.0 };
    f.draw(cv, th.ui.1, l.px(11.0), &label, pill.cx() - lw / 2.0 + off, pill.cy() + l.px(4.0) + off, c);
}

/// Distance from a word's start to the middle of its recognition letter.
/// Measured with the letter (and the one before it) together, so kerning
/// between them is included.
pub fn recognition_x(f: &mut Fonts, face: Face, px: f32, s: &str) -> f32 {
    let k = reader_core::book::orp_index(s);
    let upto = s.char_indices().nth(k).map_or(s.len(), |(i, _)| i);
    let through = s.char_indices().nth(k + 1).map_or(s.len(), |(i, _)| i);
    (f.measure(face, px, &s[..upto]) + f.measure(face, px, &s[..through])) / 2.0
}

/// Optional guide lines: thin lines across the page just above and below
/// the word, each with a short tick pointing at the centre letter (the
/// recognition letter, or the middle of a centred word). Both stay put from
/// word to word, so they are drawn once and never get in the word's way.
/// Windows 98 draws them as a groove (grey with a light grey line under).
fn draw_guides(cv: &mut Canvas, c: &Ctx, base: f32, ascent: f32, descent: f32) {
    let (th, l, app) = (c.th, c.l, c.app);
    let p = paper(th, l);
    let cx = if app.settings.position == 1 { fixation_x(p) } else { p.cx() };
    let gap = l.px(9.0);
    let tick = l.px(7.0);
    let top = (base - ascent - gap) as i32;
    let bottom = (base + descent + gap) as i32;
    // In a list, the lines start after its column of markers.
    let x = match app.reader.book.list_at(app.reader.pos()) {
        Some((list, _)) => p.x + list_margin(l, list),
        None => p.x + l.i(6.0),
    };
    let w = p.right() - l.i(6.0) - x;
    let tx = cx.round() as i32;
    if th.chrome == Chrome::Win98 {
        for (y, down) in [(top, true), (bottom, false)] {
            // A groove: on the white page an etch's white half would vanish,
            // so the light half is the 98 light grey.
            cv.fill(Rect::new(x, y, w, 1), 0x808080);
            cv.fill(Rect::new(x, y + 1, w, 1), 0xDFDFDF);
            let (ty, th_) = if down { (y + 2, tick as i32) } else { (y - tick as i32, tick as i32) };
            cv.fill(Rect::new(tx, ty, 1, th_), 0x808080);
            cv.fill(Rect::new(tx + 1, ty, 1, th_), 0xDFDFDF);
        }
    } else {
        let grey = mix(th.page, th.dim, 170);
        for (y, down) in [(top, true), (bottom, false)] {
            cv.fill(Rect::new(x, y, w, 1), grey);
            let ty = if down { y + 1 } else { y - tick as i32 };
            cv.fill(Rect::new(tx, ty, 1, tick as i32), grey);
        }
    }
}

/// Where the eye rests in Word and Phrase modes: a little left of centre,
/// as the Spritz reticle, so long words and groups have room on the right.
pub fn fixation_x(p: Rect) -> f32 {
    p.x as f32 + p.w as f32 * 0.37
}

/// The horizontal strip the ticker's text covers.
fn ticker_band(f: &mut Fonts, c: &Ctx) -> Rect {
    let px = word_px(c) * PHRASE_SCALE;
    let m = f.line(family(c.app.settings.font).face(Style::PLAIN), px);
    let base = c.l.word.cy() + (m.ascent - m.descent) / 2.0;
    let pad = c.l.px(3.0);
    Rect::new(c.l.word.x, (base - m.ascent - pad) as i32, c.l.word.w, (m.ascent + m.descent + 2.0 * pad) as i32 + 1)
}

/// Ticker: the text glides right to left as one line at reading speed. The
/// word being read sits a third of the way in; between words it slides
/// smoothly (reader progress), so the eye can stay still.
fn draw_ticker(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    let book = &app.reader.book;
    let fam = family(app.settings.font);
    let px = word_px(c) * PHRASE_SCALE;
    let p = paper(th, l);
    let pos = app.reader.pos();
    let base = l.word.cy() + {
        let m = f.line(fam.face(Style::PLAIN), px);
        (m.ascent - m.descent) / 2.0
    };
    let space = f.measure(fam.face(Style::PLAIN), px, " ");
    let word = |i: usize| book.word(i).unwrap();
    let cur = word(pos);
    let cw = f.measure(fam.face(cur.style), px, running_text(book, cur));
    // Typewriter: the line jumps one word per step and stands still in
    // between (a glide is tiring for the eye). The new word types in at the
    // anchor; the words read move to the left in steps.
    let _ = cw;
    // With the recognition point, the new word's letter lands on the same
    // fixation point as in Word mode; otherwise words start at the anchor.
    let x_cur = if app.settings.position == 1 {
        fixation_x(p) - recognition_x(f, fam.face(cur.style), px, running_text(book, cur))
    } else {
        p.x as f32 + p.w as f32 * 0.32
    };
    cv.clip(l.word.intersect(&p));
    let colour = |w: reader_core::Word, past: bool| {
        if past { th.dim } else if w.style.heading() { th.heading } else { th.text }
    };
    let mut x = x_cur;
    let mut i = pos;
    while x < p.right() as f32 && i < book.len() {
        let w = word(i);
        x += f.draw(cv, fam.face(w.style), px, running_text(book, w), x, base, colour(w, false)) + space;
        i += 1;
    }
    let mut x = x_cur - space;
    let mut i = pos;
    while x > p.x as f32 && i > 0 {
        i -= 1;
        let w = word(i);
        let s = running_text(book, w);
        let ww = f.measure(fam.face(w.style), px, s);
        f.draw(cv, fam.face(w.style), px, s, x - ww, base, colour(w, true));
        x -= ww + space;
    }
    cv.unclip();
}

/// Hold-to-scroll: the text as one line, current word highlighted at the centre.
fn draw_line(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    let book = &app.reader.book;
    let fam = family(app.settings.font);
    let px = word_px(c) * 0.62;
    let p = paper(th, l);
    let pos = app.reader.pos();
    let base = word_baseline(f, c);
    let m = f.line(fam.face(Style::PLAIN), px);
    let space = f.measure(fam.face(Style::PLAIN), px, " ");
    let word = |i: usize| book.word(i).unwrap();
    let cur = word(pos);
    let cur_s = running_text(book, cur);
    let cw = f.measure(fam.face(cur.style), px, cur_s);
    let x0 = p.cx() - cw / 2.0;
    cv.clip(l.word.intersect(&p));
    let pad = l.px(4.0);
    let hl = Rect::new((x0 - pad) as i32, (base - m.ascent - pad / 2.0) as i32, (cw + 2.0 * pad) as i32, (m.ascent + m.descent + pad) as i32);
    cv.rrect(hl, th.radius.max(2.0), Paint::Solid(th.mark));
    f.draw(cv, fam.face(cur.style), px, cur_s, x0, base, th.mark_text);
    let mut x = x0 + cw + space;
    let mut i = pos + 1;
    while x < p.right() as f32 && i < book.len() {
        let w = word(i);
        x += f.draw(cv, fam.face(w.style), px, running_text(book, w), x, base, th.text) + space;
        i += 1;
    }
    let mut x = x0 - space;
    let mut i = pos;
    while x > p.x as f32 && i > 0 {
        i -= 1;
        let w = word(i);
        let s = running_text(book, w);
        let ww = f.measure(fam.face(w.style), px, s);
        f.draw(cv, fam.face(w.style), px, s, x - ww, base, th.dim);
        x -= ww + space;
    }
    cv.unclip();
}

/// Under the word, only while paused: the sentence around it (RSVP's known
/// weakness is that you can't glance back; this restores the glance).
/// The sentence under the word while paused. When it is longer than its two
/// lines, the two lines follow the current word and the ▲▼ beside it scroll
/// through the rest. Returns (can scroll up, can scroll down, scroll in range).
fn draw_context(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) -> Option<(bool, bool, i16)> {
    let (th, l, app) = (c.th, c.l, c.app);
    let on_picture = matches!(app.screen, Screen::Reading)
        && app.settings.mode() != Mode::Ticker
        && app.reader.shown().len() == 1
        && app.reader.book.word(app.reader.pos()).is_some_and(|w| app.reader.book.is_image(w));
    if on_picture {
        return None; // the picture covers this area
    }
    if split_below(app) {
        return None; // the table or figure below is the context here
    }
    // In a list the sentence starts after the column of markers (which
    // runs the whole side); elsewhere it takes the full width.
    let p = paper(th, l);
    let skip = app.reader.book.list_at(app.reader.shown().start).map_or(0, |(list, _)| list_margin(l, list) - (l.context.x.max(p.x) - p.x));
    let context = Rect::new(l.context.x + skip, l.context.y, l.context.w - skip, l.context.h);
    clear(cv, th, l, context);
    let r = context.intersect(&p);
    if let Screen::Line { .. } = app.screen {
        let s = up(th, "Release to keep reading from here");
        let w = f.measure(th.ui.0, l.px(11.0), &s);
        f.draw(cv, th.ui.0, l.px(11.0), &s, r.cx() - w / 2.0, r.cy() + l.px(4.0), th.dim);
        return None;
    }
    if app.screen != Screen::Reading || app.reader.is_playing() || app.reader.book.is_empty() || !app.settings.context {
        return None;
    }
    if app.reader.shown().len() == 1 && app.reader.book.word(app.reader.pos()).is_some_and(|w| app.reader.book.is_image(w)) {
        return None; // a picture fills the stage; no sentence under it
    }
    // Windows 98: the sentence and the numbers share one sunken pane, above
    // the progress bar; its text is black on the grey face.
    let win98 = th.chrome == Chrome::Win98;
    if win98 {
        pane_98(f, cv, c);
    }
    let text_c = if win98 { BLACK } else { th.dim };
    let book = &app.reader.book;
    let fam = family(app.settings.font);
    let px = l.px(12.5);
    let face = fam.face(Style::PLAIN);
    let space = f.measure(face, px, " ");
    let shown = app.reader.shown();
    let start = book.sentence_start(shown.start);
    // The sentence uses the whole width, edge to edge; when it needs the
    // ▲▼ (more than two lines), it leaves their column free on the right.
    let edge = l.px(8.0);
    let arrows = l.px(30.0);
    let wrap = |f: &mut Fonts, max_w: f32| -> Vec<Vec<(usize, f32)>> {
        let mut lines: Vec<Vec<(usize, f32)>> = alloc::vec![Vec::new()];
        let mut lw = 0.0;
        let mut i = start;
        while i < book.len() {
            let w = book.word(i).unwrap();
            let ww = f.measure(fam.face(w.style), px, running_text(book, w));
            if lw + ww > max_w && !lines.last().unwrap().is_empty() {
                if lines.len() == 40 {
                    break;
                }
                lines.push(Vec::new());
                lw = 0.0;
            }
            lines.last_mut().unwrap().push((i, ww));
            lw += ww + space;
            if w.pause >= Pause::Sentence && i + 1 >= shown.end {
                break;
            }
            i += 1;
        }
        lines
    };
    let mut lines = wrap(f, r.w as f32 - 2.0 * edge);
    let mut area = (r.x as f32 + edge, r.right() as f32 - edge);
    if lines.len() > 2 {
        lines = wrap(f, r.w as f32 - edge - arrows);
        area.1 = r.right() as f32 - arrows;
    }
    // Two lines at a time: the current word's line first, then as scrolled.
    const ROWS: usize = 2;
    let here = lines.iter().position(|ln| ln.iter().any(|&(i, _)| i >= shown.start)).unwrap_or(0);
    let last_first = lines.len().saturating_sub(ROWS) as i16;
    let base = (here as i16).min(last_first);
    let first = (base + app.context_scroll).clamp(0, last_first);
    let visible = &lines[first as usize..(first as usize + ROWS).min(lines.len())];
    let lh = l.px(15.0);
    let top = r.y as f32 + (r.h as f32 - lh * visible.len() as f32) / 2.0 + lh * 0.78;
    let (up, down) = (first > 0, (first as usize) + ROWS < lines.len());
    if lines.len() > ROWS {
        // ▲▼, dimmed where there is nothing more.
        let [a, b] = layout::context_arrows(l);
        for (rect, icon, on) in [(a, Icon::Up, up), (b, Icon::Down, down)] {
            let col = if on { th.text } else { mix(th.page, th.dim, 90) };
            crate::icons::draw(cv, icon, rect.cx(), rect.cy(), l.px(12.0), col);
        }
    }
    // One colour, flush left (or justified, as the text alignment says); a
    // thin line right after the word(s) on screen marks where you are.
    let last_line = lines.len().saturating_sub(1);
    for (n, line) in visible.iter().enumerate() {
        let width: f32 = line.iter().map(|w| w.1).sum::<f32>() + space * (line.len().saturating_sub(1)) as f32;
        let full = area.1 - area.0;
        let gap = if app.settings.justify && first as usize + n != last_line && line.len() > 1 {
            space + (full - width).max(0.0) / (line.len() - 1) as f32
        } else {
            space
        };
        let y = top + n as f32 * lh;
        let mut x = area.0;
        for (k, &(idx, ww)) in line.iter().enumerate() {
            let w = book.word(idx).unwrap();
            f.draw(cv, fam.face(w.style), px, running_text(book, w), x, y, text_c);
            // After the last word on screen: the reading line.
            if idx + 1 == shown.end {
                let cx = if k + 1 < line.len() { x + ww + gap / 2.0 } else { x + ww + l.px(3.0) };
                cv.line((cx, y - lh * 0.72), (cx, y + lh * 0.18), l.px(1.5), text_c);
            }
            x += ww + gap;
        }
    }
    (lines.len() > ROWS).then_some((up, down, first - base))
}

// ------------------------------------------------------------------ status

/// A thin progress line always; the numbers only while paused.
fn draw_status(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    if th.chrome == Chrome::Win98 {
        draw_status_98(f, cv, c);
        return;
    }
    clear(cv, th, l, l.status);
    let p = paper(th, l);
    let pad = l.i(12.0);
    let bar = Rect::new(p.x + pad, l.status.bottom() - l.i(8.0), p.w - 2 * pad, l.i(3.0).max(2));
    let rad = (bar.h as f32 / 2.0).min(th.radius.max(0.5));
    if app.settings.progress_bar {
        cv.rrect(bar, rad, Paint::Solid(th.track));
        let filled = (app.reader.permille() as i32 * bar.w) / 1000;
        if filled > 0 {
            cv.rrect(Rect::new(bar.x, bar.y, filled.max(bar.h), bar.h), rad, Paint::Solid(th.fill));
        }
    }
    if app.reader.is_playing() || !app.settings.book_info {
        return;
    }
    let base = bar.y as f32 - l.px(4.0);
    let px = l.px(10.5);
    let b = &app.reader.book;
    let left = match (app.screen, app.page_index()) {
        (Screen::Page, Some(i)) if app.pages_done => format!("Page {} of {}  ·  {}%", i + 1, app.pages.len(), app.reader.permille() / 10),
        (Screen::Page, Some(i)) => format!("Page {}  ·  {}%", i + 1, app.reader.permille() / 10),
        (Screen::Page, None) => format!("Page …  ·  {}%  ·  counting pages", app.reader.permille() / 10),
        _ => {
            let mins = app.reader.ms_left() / 60_000;
            let left = if mins == 0 { String::from("< 1 min left") } else { format!("{mins} min left") };
            format!("{}%  ·  word {} of {}  ·  {left}", app.reader.permille() / 10, group(app.reader.pos() + 1), group(b.len()))
        }
    };
    let left = up(th, &left);
    let lw = f.draw_fit(cv, th.ui.0, px, &left, bar.x as f32, base, bar.w as f32, th.dim);
    if let Some(ci) = b.chapter_index(app.reader.pos()) {
        let s = up(th, &format!("ch. {} / {}", ci + 1, b.chapters().len()));
        let w = f.measure(th.ui.0, px, &s);
        if w < bar.w as f32 - lw - l.px(12.0) {
            f.draw(cv, th.ui.0, px, &s, bar.right() as f32 - w, base, th.dim);
        }
    }
}

/// The bottom of the Windows 98 screen as one strip, full width, resting on
/// the button bar: a thin 98 progress bar (sunken, filled with blocks) and,
/// while paused, the numbers in a sunken panel of the same width above it.
fn draw_status_98(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    let r = l.status;
    // The status area is part of the page box: grey 98 face behind the panels.
    clear(cv, th, l, r);
    let sunken = |cv: &mut Canvas, b: Rect| {
        cv.fill(Rect::new(b.x, b.y, b.w, 1), 0x808080);
        cv.fill(Rect::new(b.x, b.y, 1, b.h), 0x808080);
        cv.fill(Rect::new(b.x, b.bottom() - 1, b.w, 1), WHITE);
        cv.fill(Rect::new(b.right() - 1, b.y, 1, b.h), WHITE);
    };
    let x = l.stage.x;
    let w = l.stage.w;
    let bar_h = bar_h_98(c);
    let bar = Rect::new(x, l.stage.bottom() - bar_h, w, bar_h);
    let info = Rect::new(x, bar.y - l.i(16.0), w, l.i(16.0));
    // Progress: whole blocks with a pixel between, the classic 98 look.
    // A block appears all at once when its share of the book is read: the
    // bar fills block by block, never a block growing.
    if app.settings.progress_bar {
        cv.fill(bar, W98_FACE);
        sunken(cv, bar);
        let inner = bar.inset(2, 2);
        let step = l.i(6.0) + 1;
        let slots = (inner.w + 1) / step;
        let lit = app.reader.permille() as i32 * slots / 1000;
        let block_c = if app.settings.blue_blocks { 0x000080 } else { th.fill };
        for k in 0..lit {
            cv.fill(Rect::new(inner.x + k * step, inner.y, step - 1, inner.h), block_c);
        }
    }
    if app.reader.is_playing() {
        return;
    }
    if context_shown(app) {
        // One pane with the sentence above: drawn together.
        let _ = draw_context(f, cv, c);
        return;
    }
    if !app.settings.book_info {
        return;
    }
    cv.fill(info, W98_FACE);
    sunken(cv, info);
    numbers_98(f, cv, c, info);
}

/// The sunken pane of the Windows 98 screen while paused: from the sentence
/// down to the progress bar, full width, with the numbers on its last row.
/// Height of the 98 progress bar (none when it's switched off).
fn bar_h_98(c: &Ctx) -> i32 {
    if c.app.settings.progress_bar { c.l.i(9.0) } else { 0 }
}

fn pane_98(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let l = c.l;
    let bar_top = l.stage.bottom() - bar_h_98(c);
    // In a list the pane starts after the column of markers.
    let p = paper(c.th, l);
    let skip = c.app.reader.book.list_at(c.app.reader.shown().start).map_or(0, |(list, _)| (p.x + list_margin(l, list) - l.stage.x).max(0));
    let pane = Rect::new(l.stage.x + skip, l.context.y, l.stage.w - skip, bar_top - l.context.y);
    cv.fill(pane, W98_FACE);
    cv.fill(Rect::new(pane.x, pane.y, pane.w, 1), 0x808080);
    cv.fill(Rect::new(pane.x, pane.y, 1, pane.h), 0x808080);
    cv.fill(Rect::new(pane.x, pane.bottom() - 1, pane.w, 1), WHITE);
    cv.fill(Rect::new(pane.right() - 1, pane.y, 1, pane.h), WHITE);
    if c.app.settings.book_info {
        numbers_98(f, cv, c, Rect::new(pane.x, pane.bottom() - l.i(16.0), pane.w, l.i(16.0)));
    }
}

/// Whether the sentence under the word is on screen.
fn context_shown(app: &App) -> bool {
    let on_picture = app.reader.shown().len() == 1 && app.reader.book.word(app.reader.pos()).is_some_and(|w| app.reader.book.is_image(w));
    app.screen == Screen::Reading && !app.reader.is_playing() && !app.reader.book.is_empty() && app.settings.context && !on_picture && !split_below(app)
}

/// The numbers (%, words, time left, chapter) in a 98 status row.
fn numbers_98(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, info: Rect) {
    let (th, l, app) = (c.th, c.l, c.app);
    let px = l.px(10.5);
    let base = info.cy() + l.px(3.5);
    let b = &app.reader.book;
    let left = match (app.screen, app.page_index()) {
        (Screen::Page, Some(i)) if app.pages_done => format!("Page {} of {}  ·  {}%", i + 1, app.pages.len(), app.reader.permille() / 10),
        (Screen::Page, Some(i)) => format!("Page {}  ·  {}%", i + 1, app.reader.permille() / 10),
        (Screen::Page, None) => format!("Page …  ·  {}%  ·  counting pages", app.reader.permille() / 10),
        _ => {
            let mins = app.reader.ms_left() / 60_000;
            let left = if mins == 0 { String::from("< 1 min left") } else { format!("{mins} min left") };
            format!("{}%  ·  word {} of {}  ·  {left}", app.reader.permille() / 10, group(app.reader.pos() + 1), group(b.len()))
        }
    };
    let pad = l.px(5.0);
    let avail = info.w as f32 - 2.0 * pad;
    let lw = f.draw_fit(cv, th.ui.0, px, &left, info.x as f32 + pad, base, avail, BLACK);
    if let Some(ci) = b.chapter_index(app.reader.pos()) {
        let s = format!("ch. {} / {}", ci + 1, b.chapters().len());
        let cw = f.measure(th.ui.0, px, &s);
        if cw < avail - lw - l.px(12.0) {
            f.draw(cv, th.ui.0, px, &s, info.right() as f32 - pad - cw, base, BLACK);
        }
    }
}

/// 12345 → "12,345".
fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ------------------------------------------------------------------ toolbar

fn draw_toolbar(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    bar_bg(cv, th, l.toolbar, true);
    if th.chrome == Chrome::Win98 {
        bevel(cv, l.toolbar, false);
    }
    let (buttons, label) = toolbar(app, l);
    let lit = app.lit(c.now);
    for b in &buttons {
        draw_icon_button(cv, th, l, b, lit == Some(b.hit));
    }
    if let Some(lb) = label {
        let (fg, dim) = bar_label_colours(th);
        let big = l.px(15.0);
        let w = f.measure(th.ui.1, big, &lb.big);
        f.draw(cv, th.ui.1, big, &lb.big, lb.rect.cx() - w / 2.0, lb.rect.cy() + l.px(2.0), fg);
        let small = up(th, &lb.small);
        let sw = f.measure(th.ui.0, l.px(9.5), &small);
        f.draw(cv, th.ui.0, l.px(9.5), &small, lb.rect.cx() - sw / 2.0, lb.rect.cy() + l.px(13.0), dim);
    }
}

// ------------------------------------------------------------------ toast

pub fn toast_text(app: &App, fb: Feedback) -> String {
    let limit = fb.tone == Tone::Limit;
    match fb.msg {
        Msg::Playing => "Reading".into(),
        Msg::Paused => "Paused".into(),
        Msg::Speed(n) if limit && n <= reader_core::reader::MIN_WPM => format!("Slowest: {n} wpm"),
        Msg::Speed(n) if limit => format!("Fastest: {n} wpm"),
        Msg::Speed(n) => format!("{n} words per minute"),
        // Jumps say where you are from where you started: "3 sentences forward".
        Msg::Skipped { net, skip } => match skip {
            Skip::Sentence => moved(net, "sentence", "sentences", 1),
            Skip::Paragraph => moved(net, "paragraph", "paragraphs", 1),
            Skip::Words(n) => moved(net, "word", "words", n as i32),
        },
        Msg::Turned { net } => moved(net, "page", "pages", 1),
        Msg::Stepped { net } => moved(net, "word", "words", 1),
        Msg::PageBack => "Previous page".into(),
        Msg::PageForward => "Next page".into(),
        Msg::AtStart => "Start of book".into(),
        Msg::AtEnd => "End of book".into(),
        Msg::Top => "Top of list".into(),
        Msg::Bottom => "End of list".into(),
        Msg::Set(kind, i) => format!("{}: {}", kind.title(), app.pick_label(kind, i)),
        Msg::Kept => "Kept as before".into(),
        Msg::Restarted => "From the start".into(),
        Msg::Finished => "The end. Play starts over".into(),
        Msg::Sleeping => "Going to sleep".into(),
        Msg::TurningOff => "Turning off · BOOT turns it on".into(),
        Msg::PagesView => "Page view".into(),
        Msg::SpeedView => "Speed view".into(),
        Msg::Rotated => "Screen rotated".into(),
        Msg::NoChapters => "This book has no chapters".into(),
        Msg::Highlight(true) => "Highlight on".into(),
        Msg::Highlight(false) => "Highlight off".into(),
        Msg::Wifi(true) => "Web view: Wi-Fi FastReader".into(),
        Msg::Wifi(false) => "Web view off".into(),
        Msg::BookAdded => "Book added to the library".into(),
        Msg::BookRemoved => "Book deleted".into(),
        Msg::Bookmarked => "Bookmarked".into(),
        Msg::NoCard => "No SD card in the reader".into(),
        Msg::NoBooks => "No books to delete".into(),
        Msg::Deleting => "Deleting…".into(),
        Msg::CantDelete => "This book can't be deleted".into(),
        Msg::PictureHeld => "Picture: press play to go on".into(),
        Msg::CaptionShown => "Description shown".into(),
        Msg::CardRemoved => "SD card removed".into(),
        Msg::WebIdleOff => "Web view off (unused)".into(),
        Msg::CardInserted => "SD card inserted".into(),
        Msg::CaptionHidden => "Description hidden".into(),
        Msg::Opening(i) => format!("Opening {}…", app.library.get(i as usize).map_or("the book", |t| t.as_str())),
        Msg::Formatting => "Formatting the card…".into(),
        Msg::CardReady => "SD card ready".into(),
        Msg::CardFailed => "Could not format the card".into(),
        Msg::BookmarkRemoved => "Bookmark removed".into(),
        Msg::NoBookmarks => "No bookmarks: tap the corner".into(),
        Msg::BooksRemoved => "Uploaded books removed".into(),
        Msg::Shown => String::new(),
    }
}

/// A message chip centred in `area` (the title bar).
fn draw_toast(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, area: Rect) {
    let (th, l, app) = (c.th, c.l, c.app);
    let Some(t) = app.toast() else { return };
    let text = up(th, &toast_text(app, t.feedback));
    // A long message gets a little smaller and tighter before it would be
    // cut short.
    let (mut px, mut pad) = (l.px(12.0), l.px(12.0));
    for (size, p) in [(12.0, 12.0), (11.0, 8.0), (10.0, 6.0)] {
        (px, pad) = (l.px(size), l.px(p));
        if f.measure(th.ui.1, px, &text) <= area.w as f32 - 2.0 * pad {
            break;
        }
    }
    let tw = f.measure(th.ui.1, px, &text).min(area.w as f32 - 2.0 * pad);
    let w = tw + 2.0 * pad;
    let h = (area.h as f32 - l.px(5.0)).min(l.px(22.0));
    let r = Rect::new((area.cx() - w / 2.0) as i32, (area.cy() - h / 2.0) as i32, w as i32, h as i32);
    let limit = t.feedback.tone == Tone::Limit;
    let (bg, fg) = if limit { (th.limit, th.limit_text) } else { (th.toast, th.toast_text) };
    let radius = match th.chrome {
        Chrome::Win98 => 0.0,
        _ => l.px(4.0),
    };
    let edge = if limit && th.chrome != Chrome::Win98 { mix(th.limit, BLACK, 50) } else { th.toast_edge };
    cv.rrect(r, radius, Paint::Solid(edge));
    let inner = r.inset(1, 1);
    if th.chrome == Chrome::Vista && !limit {
        cv.rrect(inner, (radius - 1.0).max(0.0), Paint::Vertical(&[(0, 0xF6F9FD), (255, 0xE3EBF5)]));
    } else {
        cv.rrect(inner, (radius - 1.0).max(0.0), Paint::Solid(bg));
    }
    f.draw_fit(cv, th.ui.1, px, &text, r.cx() - tw / 2.0, r.cy() + px * 0.36, tw + 1.0, fg);
}

// ------------------------------------------------------------------ page view

fn page_area(th: &Theme, l: &Layout) -> Rect {
    let p = paper(th, l);
    Rect::new(p.x + l.i(14.0), p.y + l.i(8.0), p.w - l.i(28.0), l.status.y - p.y - l.i(10.0))
}

struct Placed {
    idx: usize,
    x: f32,
    base: f32,
    w: f32,
    face: Face,
    px: f32,
    /// A picture's drawn height (0 for words); `base` is then its bottom.
    img_h: f32,
}

/// Lays out one page starting at word `start`; returns the words and where
/// the next page starts. Pagination and drawing share this, so they agree.
///
/// Typography follows the reader's settings: line spacing (tight / normal /
/// airy), paragraphs spaced apart or indented like a printed book (no indent
/// after a heading, as in print), and ragged or justified lines (a line is
/// never stretched by more than a sixth, and paragraph ends stay ragged).
fn layout_page(f: &mut Fonts, app: &App, area: Rect, start: usize, l: &Layout) -> (Vec<Placed>, usize) {
    let book = &app.reader.book;
    let st = &app.settings;
    let fam = family(st.font);
    let base_px = l.px(PAGE_PX[st.size.min(2) as usize]);
    let leading = [1.18, 1.36, 1.6][st.spacing.min(2) as usize];
    let indent = base_px * 1.6;
    let mut out: Vec<Placed> = Vec::new();
    let mut y = area.y as f32;
    let mut line: Vec<Placed> = Vec::new();
    let mut x = 0.0;
    let mut line_heading = false;
    let mut i = start;
    let mut gap_before = 0.0;

    // Finishes a line; returns false if it doesn't fit on the page.
    let flush = |line: &mut Vec<Placed>, out: &mut Vec<Placed>, y: &mut f32, heading: bool, gap: f32, last: bool, f: &mut Fonts| -> bool {
        if line.is_empty() {
            return true;
        }
        let m = f.line(line[0].face, line[0].px);
        let lh = m.height * if heading { 1.15 } else { leading };
        if *y + gap + lh > area.bottom() as f32 && !out.is_empty() {
            return false;
        }
        *y += gap;
        let base = *y + m.ascent;
        // Justify: share the leftover width between the gaps.
        let n = line.len();
        let right = line[n - 1].x + line[n - 1].w;
        let spare = area.right() as f32 - right;
        let stretch = if st.justify && !last && !heading && n > 1 && spare < area.w as f32 / 6.0 { spare / (n - 1) as f32 } else { 0.0 };
        for (k, mut p) in line.drain(..).enumerate() {
            p.base = base;
            p.x += stretch * k as f32;
            out.push(p);
        }
        *y += lh;
        true
    };
    let next_of = |out: &Vec<Placed>| out.last().map_or(start + 1, |p| p.idx + 1);

    while i < book.len() {
        let w = book.word(i).unwrap();
        if book.is_image(w) {
            // A picture is a block of its own, scaled to the column.
            if !flush(&mut line, &mut out, &mut y, line_heading, gap_before, true, f) {
                let next = next_of(&out);
                return (out, next);
            }
            x = 0.0;
            let (iw, ih) = book.image_dims(w).map_or((area.w as f32, base_px * 2.0), |(w, h)| (w as f32, h as f32));
            let scale = (area.w as f32 / iw).min(area.h as f32 / ih).min(2.0);
            let (dw, dh) = (iw * scale, ih * scale);
            let gap = base_px * 0.5;
            if y + gap + dh > area.bottom() as f32 && !out.is_empty() {
                return (out, i); // the picture starts the next page
            }
            y += gap;
            out.push(Placed { idx: i, x: area.x as f32 + (area.w as f32 - dw) / 2.0, base: y + dh, w: dw, face: fam.face(w.style), px: base_px, img_h: dh });
            y += dh + gap;
            gap_before = 0.0;
            i += 1;
            continue;
        }
        let heading = w.style.heading();
        let px = if heading { base_px * 1.3 } else { base_px };
        let face = fam.face(w.style);
        let ww = f.measure(face, px, book.text_of(w));
        let space = f.measure(face, px, " ");
        if !line.is_empty() && (heading != line_heading || x + ww > area.w as f32) {
            if !flush(&mut line, &mut out, &mut y, line_heading, gap_before, false, f) {
                let next = next_of(&out);
                return (out, next);
            }
            gap_before = 0.0;
            x = 0.0;
        }
        if line.is_empty() {
            line_heading = heading;
            // First line of a paragraph, book style: indent (not after a heading).
            let para_start = i == 0 || book.word(i - 1).is_some_and(|p| p.pause == Pause::Paragraph);
            let after_heading = i > 0 && book.word(i - 1).is_some_and(|p| p.style.heading());
            if st.indent && para_start && !heading && !after_heading && i > 0 {
                x = indent;
            }
        }
        line.push(Placed { idx: i, x: area.x as f32 + x, base: 0.0, w: ww, face, px, img_h: 0.0 });
        x += ww + space;
        i += 1;
        if w.pause == Pause::Paragraph {
            if !flush(&mut line, &mut out, &mut y, line_heading, gap_before, true, f) {
                let next = next_of(&out);
                return (out, next);
            }
            gap_before = if st.indent && !heading { 0.0 } else { base_px * 0.6 };
            x = 0.0;
        } else if w.style.line_end() {
            // Verse: the poem's own line break (never justified).
            if !flush(&mut line, &mut out, &mut y, line_heading, gap_before, true, f) {
                let next = next_of(&out);
                return (out, next);
            }
            gap_before = 0.0;
            x = 0.0;
        }
    }
    if !flush(&mut line, &mut out, &mut y, line_heading, gap_before, true, f) {
        let next = next_of(&out);
        return (out, next);
    }
    (out, book.len())
}

/// First word of the page on screen.
fn page_start(app: &App) -> usize {
    match app.page_index() {
        Some(i) => app.pages[i] as usize,
        None => app.reader.book.paragraph_start(app.reader.pos()),
    }
}

/// Whether the current phrase is highlighted on the page.
fn page_highlight(app: &App) -> bool {
    app.reader.is_playing() || app.settings.highlight
}

/// Draws the page. With `moved_from` (the previously highlighted phrase),
/// only the lines that phrase or the current one touch are redrawn.
/// Returns the damaged rectangles.
fn draw_page(f: &mut Fonts, cv: &mut Canvas, c: &Ctx, moved_from: Option<core::ops::Range<usize>>) -> Vec<Rect> {
    let (th, l, app) = (c.th, c.l, c.app);
    let area = page_area(th, l);
    let text_area = Rect::new(l.stage.x, l.stage.y, l.stage.w, l.status.y - l.stage.y);
    let start = page_start(app);
    let (placed, _) = layout_page(f, app, area, start, l);
    let book = &app.reader.book;
    let pos = app.reader.pos();
    let phrase = app.reader.shown();
    let show = page_highlight(app);

    // Group the placed words into lines (same baseline).
    let mut lines: Vec<(usize, usize)> = Vec::new();
    for (k, p) in placed.iter().enumerate() {
        match lines.last_mut() {
            Some(line) if placed[line.0].base == p.base => line.1 = k,
            _ => lines.push((k, k)),
        }
    }
    let line_rect = |f: &mut Fonts, a: usize| {
        let p = &placed[a];
        if p.img_h > 0.0 {
            return Rect::new(text_area.x, (p.base - p.img_h) as i32 - 1, text_area.w, p.img_h as i32 + 2);
        }
        let m = f.line(p.face, p.px);
        Rect::new(text_area.x, (p.base - m.ascent - l.px(2.0)) as i32, text_area.w, (m.ascent + m.descent + l.px(4.0)) as i32)
    };
    let mut damage = Vec::new();
    match &moved_from {
        None => {
            clear(cv, th, l, text_area);
            damage.push(text_area);
        }
        Some(old) => {
            for &(a, z) in &lines {
                let touches = (a..=z).any(|k| phrase.contains(&placed[k].idx) || old.contains(&placed[k].idx));
                if touches {
                    let r = line_rect(f, a).intersect(&text_area);
                    clear(cv, th, l, r);
                    damage.push(r);
                }
            }
        }
    }
    for &(a, z) in &lines {
        let r = line_rect(f, a);
        if moved_from.is_some() && !damage.iter().any(|d| *d == r.intersect(&text_area)) {
            continue;
        }
        // The phrase being read: one highlight shape per line.
        if show {
            let lit: Vec<usize> = (a..=z).filter(|&k| placed[k].img_h == 0.0 && phrase.contains(&placed[k].idx)).collect();
            if let (Some(&first), Some(&last)) = (lit.first(), lit.last()) {
                let (p0, p1) = (&placed[first], &placed[last]);
                let m = f.line(p0.face, p0.px);
                let pad = l.px(2.5);
                let hr = Rect::new((p0.x - pad) as i32, (p0.base - m.ascent - pad * 0.4) as i32, (p1.x + p1.w - p0.x + 2.0 * pad) as i32, (m.ascent + m.descent + pad) as i32);
                cv.rrect(hr, th.radius.clamp(1.0, 4.0), Paint::Solid(th.mark));
            }
        }
        for p in &placed[a..=z] {
            let w = book.word(p.idx).unwrap();
            if p.img_h > 0.0 {
                let r = Rect::new(p.x as i32, (p.base - p.img_h) as i32, p.w as i32 + 1, p.img_h as i32 + 1);
                match book.image_of(w) {
                    Some(img) => {
                        cv.image(r, img.w, img.h, &img.px);
                    }
                    None => {
                        cv.rrect_stroke(r, 2.0, th.dim);
                    }
                }
                if show && phrase.contains(&p.idx) {
                    // The picture being "read": a frame instead of a highlight.
                    cv.rrect_stroke(Rect::new(r.x - 2, r.y - 2, r.w + 4, r.h + 4), 3.0, th.fill);
                }
                continue;
            }
            let lit = show && phrase.contains(&p.idx);
            let colour = if lit { th.mark_text } else if w.style.heading() { th.heading } else { th.text };
            if !show && p.idx == pos && pos != start {
                // Where speed reading left off.
                cv.fill(Rect::new(p.x as i32, (p.base + l.px(3.0)) as i32, p.w as i32, l.i(2.0).max(1)), th.fill);
            }
            f.draw(cv, p.face, p.px, book.text_of(w), p.x, p.base, colour);
        }
    }
    damage
}

// ------------------------------------------------------------------ lists

fn draw_list(f: &mut Fonts, cv: &mut Canvas, c: &Ctx) {
    let (th, l, app) = (c.th, c.l, c.app);
    let g = list_geom(app, l);
    let lit = app.lit(c.now);
    cv.paint_rect(Rect::new(0, g.header.bottom(), l.screen.w, l.screen.h - g.header.bottom()), Paint::Vertical(th.list));
    match th.chrome {
        Chrome::Vista => {
            cv.paint_rect(g.header, Paint::Vertical(&[(0, 0x6F9CC4), (110, 0x3E6E99), (255, 0x234A72)]));
            cv.fill(Rect::new(0, g.header.bottom() - 1, g.header.w, 1), 0x0B1B28);
        }
        _ => bar_bg(cv, th, g.header, false),
    }
    if th.chrome == Chrome::Win98 {
        bevel(cv, g.header, false); // raised, like the reading screen's title bar
    }
    let title_c = match th.chrome {
        Chrome::Vista | Chrome::Win98 => WHITE,
        _ => th.bar_text,
    };
    // The reading screen's four menu buttons stay; the open one is pressed.
    let hb = header_buttons(l);
    let open = app.active_group();
    for (k, b) in hb.iter().enumerate() {
        draw_menu_button(cv, c, b, k, open == Some(k as u8), lit == Some(b.hit));
    }
    for b in [&g.back, &g.close] {
        draw_icon_button(cv, th, l, b, lit == Some(b.hit));
    }
    // The list's name between them; a message takes its place for a moment.
    let gap = Rect::new(hb[3].rect.right() + l.i(6.0), g.header.y, g.back.rect.x - l.i(6.0) - hb[3].rect.right() - l.i(6.0), g.header.h);
    if app.toast().is_some() {
        draw_toast(f, cv, c, gap);
    } else {
        let title = up(th, &g.title);
        f.draw_fit(cv, th.ui.1, l.px(13.0), &title, gap.x as f32, g.header.cy() + l.px(4.5), gap.w as f32, title_c);
    }

    let sel = match app.screen {
        Screen::Menu { sel } | Screen::Pick { sel, .. } => Some(sel),
        _ => None,
    };
    let original = match app.screen {
        Screen::Pick { original, .. } => Some(original),
        _ => None,
    };
    let fam_list = layout::is_font_list(app);
    let theme_list = matches!(app.screen, Screen::Pick { kind: reader_core::app::PickKind::Theme, .. });
    let text_c = th.row.text;
    // Windows 98: read-only facts sit in a sunken white box, like a
    // properties panel.
    if th.chrome == Chrome::Win98 {
        let infos: Vec<Rect> = g.rows.iter().filter(|r| matches!(r.kind, RowKind::Info(..))).map(|r| r.rect).collect();
        if let (Some(a), Some(z)) = (infos.first(), infos.last()) {
            let bx = Rect::new(a.x - l.i(4.0), a.y - l.i(4.0), a.w + l.i(8.0), z.bottom() - a.y + l.i(8.0));
            cv.fill(bx, WHITE);
            bevel(cv, bx, true);
        }
    }
    for row in &g.rows {
        let r = row.rect;
        match &row.kind {
            RowKind::Section(name) => {
                let s = up(th, name);
                f.draw(cv, th.ui.1, l.px(10.5), &s, r.x as f32 + l.px(4.0), r.bottom() as f32 - l.px(5.0), th.section);
            }
            RowKind::Title(t, author, i) => {
                // The open book in Resume's place (tap it to go on reading):
                // one row in two parts, a small "Reading" label, then the title.
                let hot = lit == Some(Hit::Row(*i)) || (app.keyed && sel == Some(*i));
                let fg = button(cv, th, l, r, Kind::Row, hot);
                let dim = if hot { fg } else { mix(fg, th.row.face[0].1, 100) };
                let base = r.cy() + l.px(4.5);
                let label = up(th, "Reading");
                let lx = r.x as f32 + l.px(10.0);
                let lw = f.measure(th.ui.0, l.px(11.0), &label);
                f.draw(cv, th.ui.0, l.px(11.0), &label, lx, base - l.px(0.5), dim);
                // The divider between the two parts.
                let dx = (lx + lw + l.px(9.0)).round() as i32;
                let (dy, dh) = (r.y + l.i(6.0), r.h - l.i(12.0));
                if th.chrome == Chrome::Win98 {
                    cv.fill(Rect::new(dx, dy, 1, dh), 0x808080);
                    cv.fill(Rect::new(dx + 1, dy, 1, dh), WHITE);
                } else {
                    cv.fill(Rect::new(dx, dy, 1, dh), mix(fg, th.row.face[0].1, 170));
                }
                let x = dx as f32 + l.px(10.0);
                let room = r.right() as f32 - l.px(10.0) - x;
                let tw = f.draw_fit(cv, th.ui.1, l.px(13.5), t, x, base, room, fg);
                let rest = room - tw - l.px(8.0);
                if !author.is_empty() && f.measure(th.ui.0, l.px(11.5), author) <= rest {
                    f.draw(cv, th.ui.0, l.px(11.5), author, x + tw + l.px(8.0), base, dim);
                }
            }
            RowKind::Info(k, v) => {
                f.draw(cv, th.ui.0, l.px(12.0), &up(th, k), r.x as f32 + l.px(6.0), r.cy() + l.px(4.0), mix(text_c, th.list[0].1, 110));
                let max = r.w as f32 * 0.64;
                let vw = f.measure(th.ui.0, l.px(12.0), v).min(max);
                f.draw_fit(cv, th.ui.0, l.px(12.0), v, r.right() as f32 - l.px(6.0) - vw, r.cy() + l.px(4.0), max, text_c);
                cv.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), mix(text_c, th.list[0].1, 215));
            }
            RowKind::Item(i) => {
                // In the Theme list each row is its own theme's main button
                // (as each font is shown in its own font).
                let th = if theme_list { theme(*i) } else { th };
                // Lit: the finger on it, the current choice in a list of
                // choices, and the ▲▼ selection only when keys are used.
                let hot = lit == Some(Hit::Row(*i)) || (app.keyed && sel == Some(*i)) || original == Some(*i);
                // Its main button (Vista's blue, like ▶): the theme at a glance.
                let fg = button(cv, th, l, r, if theme_list { Kind::Primary } else { Kind::Row }, hot);
                let dim = if hot { fg } else { mix(fg, th.row.face[0].1, 100) };
                let (label, value, sub) = layout::row_text(app, *i);
                let mut x = r.x as f32 + l.px(10.0);
                if let Some(o) = original {
                    // Radio: the dot marks what was set before you started browsing.
                    let rcx = x + l.px(4.0);
                    cv.ring(rcx, r.cy(), l.px(5.0), 1.2, dim);
                    if o == *i {
                        cv.circle(rcx, r.cy(), l.px(2.6), Paint::Solid(fg));
                    }
                    x += l.px(16.0);
                }
                let label = up(th, &label);
                let base = r.cy() + l.px(4.8);
                if fam_list {
                    // Each font name is shown in its own font.
                    let face = family(*i).face(Style::PLAIN);
                    f.draw_fit(cv, face, l.px(15.0), &label, x, base, r.w as f32 * 0.88, fg);
                } else {
                    f.draw_fit(cv, th.ui.0, l.px(13.5), &label, x, base, r.w as f32 * 0.58, fg);
                }
                let mut right = r.right() as f32 - l.px(9.0);
                if sub {
                    icons::draw(cv, Icon::PageForward, right - l.px(4.0), r.cy(), l.px(11.0), dim);
                    right -= l.px(14.0);
                }
                if let Some(v) = value {
                    let v = up(th, &v);
                    let max = r.w as f32 * 0.38;
                    let vw = f.measure(th.ui.0, l.px(12.0), &v).min(max);
                    f.draw_fit(cv, th.ui.0, l.px(12.0), &v, right - vw, base, max, dim);
                }
            }
        }
    }
    if let Some((upb, downb)) = &g.scroll {
        for b in [upb, downb] {
            let hot = lit == Some(b.hit);
            let fg = button(cv, th, l, b.rect, Kind::Row, hot);
            icons::draw(cv, b.icon, b.rect.cx(), b.rect.cy(), l.px(16.0), fg);
        }
        if let (Some((a, z)), Chrome::Win98) = (g.thumb, th.chrome) {
            // The 98 scrollbar: a checkered track between the arrow buttons,
            // a raised thumb on it.
            let track = Rect::new(upb.rect.x, upb.rect.bottom(), upb.rect.w, downb.rect.y - upb.rect.bottom());
            for y in track.y..track.bottom() {
                for x in track.x..track.right() {
                    cv.fill(Rect::new(x, y, 1, 1), if (x + y) % 2 == 0 { WHITE } else { W98_FACE });
                }
            }
            let h = track.h as f32;
            // Whole pixels from both ends, so a thumb at the end meets the
            // bottom arrow exactly.
            let top = track.y + (a * h).round() as i32;
            let bottom = (track.y + (z * h).round() as i32).max(top + 10).min(track.bottom());
            let thumb = Rect::new(track.x, bottom.min(track.bottom()) - (bottom - top), track.w, bottom - top);
            cv.fill(thumb, W98_FACE);
            bevel(cv, thumb, false);
        } else if let Some((a, z)) = g.thumb {
            let col = upb.hit_rect;
            let x = col.x + col.w / 2 - l.i(1.5);
            let y0 = upb.rect.bottom() + l.i(3.0);
            let h = (downb.rect.y - l.i(3.0) - y0) as f32;
            cv.rrect(Rect::new(x, y0, l.i(3.0).max(2), h as i32), 1.5, Paint::Solid(mix(text_c, th.list[0].1, 200)));
            cv.rrect(Rect::new(x, y0 + (a * h) as i32, l.i(3.0).max(2), ((z - a) * h).max(6.0) as i32), 1.5, Paint::Solid(mix(text_c, th.list[0].1, 90)));
        }
    }
}
