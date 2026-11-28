//! Custom emoji in message text: the fallback emoji keeps its place in the layout and the
//! picture is drawn over it once it arrives. Bubbles are free functions, so the pictures are
//! reached through the egui context rather than passed down every call.
//!
//! Animated (`.tgs`) emoji play: a thread draws the whole loop once at text size, the frames are
//! kept per document id and one small texture per emoji shows the frame of the moment. Only
//! emoji painted on screen are played, and only so many at a time; the rest keep their still.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};

use super::*;
use crate::format::{Span, Style};
use eframe::egui::{ColorImage, Galley, Painter, text::CCursor, text::LayoutJob};

#[derive(Default)]
struct Shelf {
    usage: ReactionUsage,
    usage_path: Option<PathBuf>,
    /// Pictures by document id. Tiny, so they stay outside the texture budget.
    tex: HashMap<i64, TextureHandle>,
    /// Ids drawn this frame without a picture.
    wanted: HashSet<i64>,
    /// Ids already asked for: they are not asked again.
    asked: HashSet<i64>,
    /// `.tgs` files of animated emoji by document id.
    files: HashMap<i64, PathBuf>,
    /// Emoji being played.
    anims: HashMap<i64, Anim>,
    /// Animated emoji painted on screen this frame.
    seen: HashSet<i64>,
    /// Files that could not be drawn: they stay still.
    broken: HashSet<i64>,
    reaction_artwork: HashMap<String, backend::ReactionArtwork>,
    reaction_catalog: Option<Vec<(String, String)>>,
    reaction_playback: HashMap<i64, f64>,
    picker_visible: HashSet<i64>,
    load_reaction_catalog: bool,
    recent: Vec<backend::ReactionChoice>,
    packs: Vec<backend::ReactionPack>,
    pack_items: HashMap<i64, Option<Vec<backend::ReactionChoice>>>,
    pending_packs: HashSet<i64>,
    load_packs: Vec<(i64, i64)>,
    /// Playing is allowed (autoplay and looping on, "reduce motion" off).
    motion: bool,
    /// Opening and using the reaction picker is UI motion, independent of media autoplay.
    picker_motion: bool,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct ReactionUsage {
    standard: HashMap<String, u32>,
    custom: HashMap<i64, u32>,
}

/// Frames per second of a played emoji, and the longest loop drawn (Telegram's are up to 3 s).
const FPS: f64 = 30.0;
const MAX_SECS: f64 = 3.0;
/// Emoji played at once; beyond it the others stay still. 24 loops of 90 frames at 48 px ≈ 20 MB.
const MAX_ANIMS: usize = 24;
// A nine-column picker can show most of the standard catalog. Its smaller frames and bounded
// number of decoders let every visible tile animate without starting a thread per tile at once.
const MAX_PICKER_ANIMS: usize = 96;
const MAX_DECODERS: usize = 8;
/// Frames of an emoji off screen this long are dropped.
const KEEP_SECS: f64 = 10.0;

struct Anim {
    /// The drawing thread's single answer: the whole loop.
    rx: Option<Receiver<Vec<Arc<ColorImage>>>>,
    frames: Vec<Arc<ColorImage>>,
    tex: Option<TextureHandle>,
    shown: usize,
    started: f64,
    seen_at: f64,
    playback: Option<f64>,
    picker: bool,
    substantial: Vec<bool>,
}

impl Anim {
    fn start(path: PathBuf, side: usize, now: f64, picker: bool) -> Self {
        let (tx, rx) = sync_channel(1);
        std::thread::spawn(move || {
            if path.extension().is_some_and(|ext| ext == "webm") {
                let frames = crate::video::emoji_frames(&path, side, (MAX_SECS * FPS) as usize).into_iter()
                    .map(|frame| Arc::new(ColorImage::from_rgba_unmultiplied([side, side], &frame))).collect();
                let _ = tx.send(frames);
                return;
            }
            let Ok(data) = std::fs::read(&path) else { return };
            let Ok(mut anim) = crate::lottie::Lottie::load(&data, side as u16) else { return };
            let count = ((anim.duration().min(MAX_SECS) * FPS).ceil() as usize).max(1);
            let frames = (0..count)
                .map(|k| Arc::new(ColorImage::from_rgba_unmultiplied([side, side], &anim.frame(k as f64 / FPS))))
                .collect();
            let _ = tx.send(frames);
        });
        Self { rx: Some(rx), frames: Vec::new(), tex: None, shown: usize::MAX, started: now, seen_at: now, playback: None, picker, substantial: Vec::new() }
    }

    /// Shows the frame of the moment; `false`: the file could not be drawn.
    fn advance(&mut self, ctx: &egui::Context, id: i64, now: f64, playback: Option<f64>) -> bool {
        if playback != self.playback {
            self.playback = playback;
            self.started = now;
        }
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(frames) => {
                    if playback.is_some() {
                        let coverage: Vec<_> = frames.iter().map(|frame| frame.pixels.iter().filter(|pixel| pixel.a() > 40).count()).collect();
                        let minimum = (coverage.iter().copied().max().unwrap_or_default() / 5).max(1);
                        self.substantial = coverage.into_iter().map(|pixels| pixels >= minimum).collect();
                    }
                    self.frames = frames;
                    self.rx = None;
                    self.started = now;
                }
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        if self.frames.is_empty() {
            return false;
        }
        let frame = ((now - self.started) * FPS) as usize;
        let k = if playback.is_some() { frame.min(self.frames.len() - 1) } else { frame % self.frames.len() };
        if k != self.shown {
            self.shown = k;
            let img = self.frames[k].clone();
            match &mut self.tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.tex = Some(ctx.load_texture(format!("emoji-anim{id}"), img, TextureOptions::LINEAR)),
            }
        }
        true
    }
}

/// Shared with the painting code through `ctx.data`.
#[derive(Clone, Default)]
pub(super) struct CustomEmoji(Arc<Mutex<Shelf>>);

fn slot() -> egui::Id {
    egui::Id::unique("custom-emoji-shelf")
}

impl CustomEmoji {
    pub(super) fn load_usage(&self, session: &std::path::Path) {
        let Some(parent) = session.parent() else { return };
        let path = parent.join("reaction-usage.json");
        let usage = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        if let Ok(mut s) = self.0.lock() {
            s.usage = usage;
            s.usage_path = Some(path);
        }
    }

    pub(super) fn needs_catalog_for_quick_reactions(&self) -> bool {
        self.0.lock().is_ok_and(|s| s.usage.standard.keys().any(|emoji| !crate::emoji::MESSAGE_QUICK_REACTIONS.contains(&emoji.as_str())))
    }

    pub(super) fn record_usage(&self, reaction: backend::ReactionChoice) {
        let Ok(mut s) = self.0.lock() else { return };
        let count = match reaction {
            backend::ReactionChoice::Standard(emoji) => s.usage.standard.entry(emoji.trim_end_matches('\u{fe0f}').to_owned()).or_default(),
            backend::ReactionChoice::Custom { id, .. } => s.usage.custom.entry(id).or_default(),
        };
        *count = count.saturating_add(1);
        if let Some(path) = &s.usage_path
            && let Ok(bytes) = serde_json::to_vec(&s.usage)
        {
            let _ = std::fs::write(path, bytes);
        }
    }
    pub(super) fn set_recent(&self, recent: Vec<backend::ReactionChoice>) {
        if let Ok(mut s) = self.0.lock() { s.recent = recent; }
    }

    pub(super) fn set_packs(&self, packs: Vec<backend::ReactionPack>) {
        if let Ok(mut s) = self.0.lock() { s.packs = packs; }
    }

    pub(super) fn set_pack_items(&self, id: i64, items: Option<Vec<backend::ReactionChoice>>) {
        if let Ok(mut s) = self.0.lock() {
            s.pending_packs.remove(&id);
            s.pack_items.insert(id, items);
        }
    }
    pub(super) fn on_reaction_artwork(&self, artwork: Vec<backend::ReactionArtwork>, expanded: bool) {
        if let Ok(mut s) = self.0.lock() {
            if expanded {
                s.reaction_catalog = Some(artwork.iter().map(|art| (art.emoji.clone(), art.title.clone())).collect());
            }
            s.reaction_artwork.extend(artwork.into_iter().map(|art| (art.emoji.clone(), art)));
        }
    }
    fn of(ctx: &egui::Context) -> Option<Self> {
        ctx.data(|d| d.get_temp::<Self>(slot()))
    }

    /// Keeps a picture that came for a custom emoji.
    pub(super) fn on_image(&self, key: ImgKey, tex: &TextureHandle) {
        if let ImgKey::Emoji(id) = key
            && let Ok(mut s) = self.0.lock()
        {
            s.tex.insert(id, tex.clone());
        }
    }

    /// Keeps the file of an animated emoji, to play it once its still picture is shown.
    pub(super) fn on_file(&self, id: i64, path: PathBuf) {
        if let Ok(mut s) = self.0.lock() {
            s.files.insert(id, path);
        }
    }

    fn texture(&self, id: i64) -> Option<egui::TextureId> {
        let mut s = self.0.lock().ok()?;
        let still = s.tex.get(&id).map(|t| t.id());
        if still.is_none() {
            s.wanted.insert(id);
        }
        let playing = s.anims.get(&id).filter(|_| s.motion).and_then(|a| a.tex.as_ref()).map(|t| t.id());
        playing.or(still)
    }

    /// The emoji is painted on screen: an animated one gets played.
    fn seen(&self, id: i64) {
        if let Ok(mut s) = self.0.lock()
            && s.files.contains_key(&id)
        {
            s.seen.insert(id);
        }
    }

    /// Once a frame: publishes itself for the painting code and returns ids to ask for.
    fn frame(&self, ctx: &egui::Context, motion: bool, picker_motion: bool) -> Vec<i64> {
        ctx.data_mut(|d| d.insert_temp(slot(), self.clone()));
        let Ok(mut s) = self.0.lock() else { return Vec::new() };
        s.motion = motion;
        s.picker_motion = picker_motion;
        let mut seen: Vec<_> = std::mem::take(&mut s.seen).into_iter().collect();
        let reaction_playback = std::mem::take(&mut s.reaction_playback);
        let mut picker_visible = std::mem::take(&mut s.picker_visible);
        picker_visible.extend(reaction_playback.keys().copied());
        if motion || picker_motion {
            let now = ctx.input(|i| i.time);
            let Shelf { tex, files, anims, broken, .. } = &mut *s;
            anims.retain(|_, a| now - a.seen_at < if a.picker { 1.5 } else { KEEP_SECS });
            seen.sort_unstable_by_key(|id| (!picker_visible.contains(id), !anims.contains_key(id), *id));
            let mut decoders = anims.values().filter(|a| a.rx.is_some()).count();
            let mut picker_count = anims.values().filter(|a| a.picker).count();
            for id in seen {
                let picker = picker_visible.contains(&id);
                if !(if picker { picker_motion } else { motion }) {
                    continue;
                }
                // The still picture first: it also means the file is on disk.
                if broken.contains(&id) || !tex.contains_key(&id) {
                    continue;
                }
                if !anims.contains_key(&id) {
                    if decoders >= MAX_DECODERS || (picker && picker_count >= MAX_PICKER_ANIMS)
                        || (!picker && anims.len() - picker_count >= MAX_ANIMS)
                    {
                        continue;
                    }
                    let Some(path) = files.get(&id) else { continue };
                    let points = if picker { 36.0 } else { 24.0 };
                    let side = ((points * ctx.pixels_per_point()).ceil() as usize).clamp(16, 56);
                    anims.insert(id, Anim::start(path.clone(), side, now, picker));
                    decoders += 1;
                    picker_count += usize::from(picker);
                }
                if let Some(a) = anims.get_mut(&id) {
                    a.seen_at = now;
                    if !a.advance(ctx, id, now, reaction_playback.get(&id).copied()) {
                        anims.remove(&id);
                        broken.insert(id);
                    }
                }
            }
        } else {
            s.anims.clear();
        }
        let wanted = std::mem::take(&mut s.wanted);
        let Shelf { tex, asked, .. } = &mut *s;
        wanted.into_iter().filter(|id| !tex.contains_key(id) && asked.insert(*id)).collect()
    }

    /// An account switch: another account may not see the same documents.
    pub(super) fn clear(&self) {
        if let Ok(mut s) = self.0.lock() {
            *s = Shelf::default();
        }
    }
}

/// The entrance runs once per popup and the selection runs once per hover.
pub(super) fn paint_reaction(p: &Painter, emoji: &str, rect: Rect, opened: Option<f64>, hovered: Option<f64>) -> bool {
    let Some(shelf) = CustomEmoji::of(p.ctx()) else { return false };
    let Ok(mut s) = shelf.0.lock() else { return false };
    let Some(art) = s.reaction_artwork.get(emoji.trim_end_matches('\u{fe0f}')) else { return false };
    let (icon, poster, appear, select) = (art.icon, art.poster, art.appear, art.select);
    let motion = s.picker_motion;
    let mut paint_once = |id: i64, playback: f64| {
        s.seen.insert(id);
        s.reaction_playback.insert(id, playback);
        s.anims.get(&id).filter(|a| a.playback == Some(playback))
            .map(|a| {
                let texture = a.tex.as_ref()
                    .filter(|_| a.substantial.get(a.shown).copied().unwrap_or(true))
                    .map(|texture| texture.id());
                (texture, a.shown == a.frames.len().saturating_sub(1))
            })
    };
    let animated = if motion {
        let entry = opened.zip(appear.or(select)).and_then(|(start, id)| paint_once(id, start));
        match entry {
            Some((tex, false)) => tex,
            _ => hovered.zip(select.filter(|id| opened.is_none() || Some(*id) != appear.or(select)))
                .and_then(|(start, id)| paint_once(id, start))
                .filter(|(_, done)| !done)
                .and_then(|(tex, _)| tex),
        }
    } else { None };
    let Some(tex) = animated.or_else(|| {
        poster.and_then(|poster| s.tex.get(&poster)).or_else(|| s.tex.get(&icon)).map(|texture| texture.id())
    }) else { return false };
    p.image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    true
}

pub(super) fn picker_motion(ctx: &egui::Context) -> bool {
    CustomEmoji::of(ctx).is_some_and(|shelf| shelf.0.lock().is_ok_and(|s| s.picker_motion))
}

impl App {
    /// Asks the backend for the custom emoji drawn without a picture last frame.
    pub(super) fn custom_emoji_frame(&mut self, ctx: &egui::Context) {
        let s = &self.settings;
        let motion = s.autoplay && s.loop_stickers && !s.reduce_motion;
        let ids = self.custom_emoji.frame(ctx, motion, !s.reduce_motion);
        // The lock is released before sending: the demo answers inside `send`.
        if !ids.is_empty() {
            self.send(Cmd::LoadCustomEmoji(ids));
        }
        let load = self.custom_emoji.0.lock().is_ok_and(|mut s| std::mem::take(&mut s.load_reaction_catalog));
        if load {
            self.send(Cmd::LoadMoreReactions);
        }
        let packs = self.custom_emoji.0.lock().map(|mut s| std::mem::take(&mut s.load_packs)).unwrap_or_default();
        for (id, access_hash) in packs {
            self.send(Cmd::LoadEmojiReactionPack { id, access_hash });
        }
    }
}

pub(super) fn open_reaction_catalog(ctx: &egui::Context) {
    if let Some(shelf) = CustomEmoji::of(ctx)
        && let Ok(mut s) = shelf.0.lock()
        && s.reaction_catalog.as_ref().is_none_or(Vec::is_empty)
    {
        s.reaction_catalog = None;
        s.load_reaction_catalog = true;
        ctx.request_repaint();
    }
}

pub(super) fn reaction_catalog(ctx: &egui::Context) -> Option<Vec<(String, String)>> {
    CustomEmoji::of(ctx)?.0.lock().ok()?.reaction_catalog.clone()
}

pub(super) fn reaction_tabs(ctx: &egui::Context) -> (Vec<backend::ReactionChoice>, Vec<backend::ReactionPack>) {
    let Some(shelf) = CustomEmoji::of(ctx) else { return Default::default() };
    shelf.0.lock().map(|s| (s.recent.clone(), s.packs.clone())).unwrap_or_default()
}

pub(super) fn request_reaction_pack(ctx: &egui::Context, pack: &backend::ReactionPack) {
    if let Some(shelf) = CustomEmoji::of(ctx)
        && let Ok(mut s) = shelf.0.lock()
        && s.pack_items.get(&pack.id).is_none_or(Option::is_none)
        && s.pending_packs.insert(pack.id)
    {
        s.pack_items.remove(&pack.id);
        s.load_packs.push((pack.id, pack.access_hash));
        ctx.request_repaint();
    }
}

pub(super) fn reaction_pack(ctx: &egui::Context, id: i64) -> Option<Option<Vec<backend::ReactionChoice>>> {
    let shelf = CustomEmoji::of(ctx)?;
    let s = shelf.0.lock().ok()?;
    s.pack_items.get(&id).cloned().map(|items| items.map(|mut items| {
        items.sort_by_key(|item| std::cmp::Reverse(match item {
            backend::ReactionChoice::Custom { id, .. } => s.usage.custom.get(id).copied().unwrap_or(0),
            _ => 0,
        }));
        items
    }))
}

pub(super) fn quick_reactions(ctx: &egui::Context) -> Vec<String> {
    let mut items = CustomEmoji::of(ctx).and_then(|shelf| shelf.0.lock().ok().map(|s| {
        s.usage.standard.iter().map(|(emoji, n)| (std::cmp::Reverse(*n), emoji.clone())).collect::<Vec<_>>()
    })).unwrap_or_default();
    items.sort_unstable();
    let mut result: Vec<_> = items.into_iter().map(|(_, emoji)| emoji).take(crate::emoji::MESSAGE_QUICK_REACTIONS.len()).collect();
    for emoji in crate::emoji::MESSAGE_QUICK_REACTIONS {
        if result.len() == crate::emoji::MESSAGE_QUICK_REACTIONS.len() {
            break;
        }
        if !result.iter().any(|item| item == emoji) {
            result.push(emoji.to_owned());
        }
    }
    result
}

pub(super) fn reaction_pack_cover(ctx: &egui::Context, id: i64) -> Option<i64> {
    let shelf = CustomEmoji::of(ctx)?;
    let s = shelf.0.lock().ok()?;
    match s.pack_items.get(&id)?.as_ref()?.first()? {
        backend::ReactionChoice::Custom { id, .. } => Some(*id),
        _ => None,
    }
}

/// Spans of custom emoji that should show a picture (not under a hidden spoiler).
fn emoji_spans(spans: &[Span], revealed: bool) -> impl Iterator<Item = (&Span, i64)> {
    spans.iter().filter_map(move |s| {
        let id = s.emoji_id()?;
        let hidden = !revealed && spans.iter().any(|o| o.style == Style::Spoiler && o.start < s.end && s.start < o.end);
        (!hidden).then_some((s, id))
    })
}

/// Lays out text whose custom emoji already have pictures: their fallback text turns invisible
/// but keeps its width, so nothing moves when the picture lands.
pub(super) fn galley(p: &Painter, mut job: LayoutJob, spans: &[Span], revealed: bool) -> Arc<Galley> {
    let Some(shelf) = CustomEmoji::of(p.ctx()) else { return p.layout_job(job) };
    let hide: Vec<(usize, usize)> = emoji_spans(spans, revealed).filter(|(_, id)| shelf.texture(*id).is_some()).map(|(s, _)| (s.start, s.end)).collect();
    if hide.is_empty() {
        return p.layout_job(job);
    }
    // `LayoutJob::append` merges neighbours of the same format, so the emoji usually share a
    // section with the text around them: cut the sections at the emoji edges.
    let mut out = Vec::with_capacity(job.sections.len() + hide.len() * 2);
    for sec in std::mem::take(&mut job.sections) {
        let (a, b) = (sec.byte_range.start.0, sec.byte_range.end.0);
        let mut cuts: Vec<usize> = hide.iter().flat_map(|h| [h.0, h.1]).filter(|c| *c > a && *c < b).collect();
        cuts.extend([a, b]);
        cuts.sort_unstable();
        cuts.dedup();
        for (i, w) in cuts.windows(2).enumerate() {
            let mut piece = sec.clone();
            piece.byte_range = egui::text::ByteIndex(w[0])..egui::text::ByteIndex(w[1]);
            if i > 0 {
                piece.leading_space = 0.0;
            }
            if hide.iter().any(|h| h.0 <= w[0] && w[1] <= h.1) {
                piece.format.color = Color32::TRANSPARENT;
            }
            out.push(piece);
        }
    }
    job.sections = out;
    p.layout_job(job)
}

/// Draws one custom emoji in a square (emoji statuses); a missing picture is asked for.
pub(super) fn paint_id(p: &Painter, id: i64, rect: Rect) {
    try_paint_id(p, id, rect);
}

pub(super) fn try_paint_id(p: &Painter, id: i64, rect: Rect) -> bool {
    let Some(shelf) = CustomEmoji::of(p.ctx()) else { return false };
    let Some(tex) = shelf.texture(id) else { return false };
    if p.clip_rect().intersects(rect) {
        shelf.seen(id);
        p.image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    true
}

pub(super) fn paint_picker_emoji(p: &Painter, id: i64, rect: Rect) -> bool {
    let Some(shelf) = CustomEmoji::of(p.ctx()) else { return false };
    let Ok(mut s) = shelf.0.lock() else { return false };
    let Some(still) = s.tex.get(&id).map(|t| t.id()) else {
        s.wanted.insert(id);
        return false;
    };
    let visible = p.clip_rect().intersects(rect);
    if visible && s.picker_motion && s.files.contains_key(&id) {
        s.picker_visible.insert(id);
        s.seen.insert(id);
    }
    let tex = s.picker_motion.then(|| s.anims.get(&id).and_then(|anim| anim.tex.as_ref()).map(|tex| tex.id()))
        .flatten().unwrap_or(still);
    if visible {
        p.image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    true
}

/// Draws the pictures of custom emoji over a galley painted at `origin`.
pub(super) fn paint(p: &Painter, galley: &Galley, origin: egui::Pos2, text: &str, spans: &[Span], revealed: bool) {
    let Some(shelf) = CustomEmoji::of(p.ctx()) else { return };
    for (s, id) in emoji_spans(spans, revealed) {
        let Some(tex) = shelf.texture(id) else { continue };
        let (Some(head), Some(tail)) = (text.get(..s.start), text.get(..s.end)) else { continue };
        let a = galley.pos_from_cursor(CCursor::new(head.chars().count()));
        let b = galley.pos_from_cursor(CCursor::new(tail.chars().count()));
        // The fallback emoji's box; a span split across rows is drawn at its start.
        let width = if (a.min.y - b.min.y).abs() < 1.0 { b.min.x - a.min.x } else { a.height() };
        let side = a.height().min(width.max(a.height() * 0.8)) * 1.05;
        let center = origin + vec2(a.min.x + width / 2.0, a.center().y);
        let r = Rect::from_center_size(center, vec2(side, side));
        if p.clip_rect().intersects(r) {
            shelf.seen(id);
            p.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }
}
