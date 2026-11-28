//! Message notifications with "Reply" and "Mark as read", as in Telegram Desktop: one per chat
//! (on Linux the next message takes the place of the previous one and the title counts them),
//! a click on the notification opens the chat. The buttons come back on a channel, the UI thread
//! acts on them in `poll_alerts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};

use super::*;

/// What came back from a notification's thread.
enum Back {
    /// The notification is on screen; `fresh` — it didn't replace the chat's previous one.
    Shown { fresh: bool },
    Action(String),
}

pub(super) struct Alerts {
    pub(super) avatars: HashMap<PeerId, PathBuf>,
    tx: mpsc::Sender<(PeerId, Back)>,
    rx: mpsc::Receiver<(PeerId, Back)>,
    /// Each chat's notification on screen (Linux ids), to replace it with the next one.
    shown: Arc<Mutex<HashMap<PeerId, u32>>>,
    /// Messages a chat's notification stands for.
    counts: HashMap<PeerId, u32>,
    /// "Reply" was pressed: the composer takes the keyboard on the next frame.
    focus: bool,
    seen: std::collections::VecDeque<(PeerId, i32)>,
    #[cfg(windows)]
    cards: std::collections::VecDeque<AlertCard>,
    #[cfg(windows)]
    pending_chat: Option<PeerId>,
    #[cfg(windows)]
    cards_ready: bool,
}

#[cfg(windows)]
struct AlertCard {
    account: u32,
    peer: PeerId,
    title: String,
    sender: String,
    body: String,
    since: f64,
}

impl Default for Alerts {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx, shown: Arc::default(), counts: HashMap::new(), focus: false, avatars: HashMap::new(), seen: Default::default(),
            #[cfg(windows)]
            cards: Default::default(),
            #[cfg(windows)]
            pending_chat: None,
            #[cfg(windows)]
            cards_ready: false,
        }
    }
}

impl App {
    pub(super) fn first_alert_delivery(&mut self, peer: PeerId, id: i32) -> bool {
        let seen = &mut self.alerts.seen;
        if seen.contains(&(peer, id)) {
            return false;
        }
        if seen.len() >= 1024 {
            seen.pop_front();
        }
        seen.push_back((peer, id));
        true
    }

    /// Shows (or updates) the chat's notification about a new message.
    pub(super) fn message_alert(&mut self, peer: PeerId, title: &str, sender: &str, body: &str) {
        #[cfg(windows)]
        if self.can_draw_alert_card() {
            self.queue_alert_card(self.accounts.active, peer, title, sender, body);
            return;
        }
        let n = self.alerts.counts.entry(peer).or_insert(0);
        *n += 1;
        let title = if *n > 1 { format!("{title} ({n})") } else { title.to_owned() };
        let replace = self.alerts.shown.lock().unwrap().get(&peer).copied().unwrap_or(0);
        // Under a local passcode the buttons would act on a locked app.
        let actions = if self.lock.on { Vec::new() } else { vec![("reply", l!("Відповісти", "Reply").to_owned()), ("read", l!("Позначити прочитаним", "Mark as read").to_owned())] };
        let avatar = (!self.lock.on).then(|| self.alerts.avatars.get(&peer).cloned()).flatten();
        let (tx, shown, ctx) = (self.alerts.tx.clone(), self.alerts.shown.clone(), self.ctx.clone());
        let (tx2, ctx2) = (tx.clone(), ctx.clone());
        crate::platform::notify_actions(
            replace,
            &title,
            sender,
            body,
            avatar,
            actions,
            move |id| {
                if id != 0 {
                    shown.lock().unwrap().insert(peer, id);
                }
                let _ = tx.send((peer, Back::Shown { fresh: id != replace }));
                ctx.request_repaint();
            },
            move |key| {
                if key != "read" {
                    crate::tray::show_window();
                }
                let _ = tx2.send((peer, Back::Action(key.to_owned())));
                ctx2.request_repaint();
            },
        );
    }

    /// Acts on the buttons pressed in notifications.
    pub(super) fn poll_alerts(&mut self) {
        #[cfg(windows)]
        if !self.lock.on && let Some(peer) = self.alerts.pending_chat
            && self.chats.iter().any(|chat| chat.id == peer)
        {
            self.alerts.pending_chat = None;
            self.open_chat(peer);
        }
        let back: Vec<_> = self.alerts.rx.try_iter().collect();
        for (peer, b) in back {
            match b {
                // The previous one was dismissed: the new notification counts from one again.
                Back::Shown { fresh: true } => {
                    self.alerts.counts.insert(peer, 1);
                }
                Back::Shown { fresh: false } => {}
                Back::Action(key) => {
                    self.alerts.counts.remove(&peer);
                    self.alerts.shown.lock().unwrap().remove(&peer);
                    if key == "read" && !self.lock.on {
                        self.apply_chat(peer, ChatAction::Read);
                        continue;
                    }
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    if !self.lock.on && self.chats.iter().any(|c| c.id == peer) {
                        self.open_chat(peer);
                        self.alerts.focus = key == "reply";
                    }
                }
            }
        }
        // A chat looked at in a focused window has nothing left to count.
        if let Some(peer) = self.selected
            && self.ctx.input(|i| i.viewport().focused.unwrap_or(true))
        {
            self.alerts.counts.remove(&peer);
        }
    }

    /// Give the composer the keyboard on the next frame.
    pub(super) fn focus_composer(&mut self) {
        self.alerts.focus = true;
    }

    /// Whether the composer should take the keyboard now (after "Reply").
    pub(super) fn take_composer_focus(&mut self) -> bool {
        std::mem::take(&mut self.alerts.focus)
    }
}

#[cfg(windows)]
impl App {
    pub(super) fn can_draw_alert_card(&self) -> bool {
        !self.settings.system_message_notifications && !self.lock.on
            && (self.alerts.cards_ready || !crate::tray::window_hidden())
    }

    fn alert_cards_id() -> egui::ViewportId {
        egui::ViewportId::from_hash_of("kurumigram-notification-cards")
    }

    pub(super) fn queue_alert_card(&mut self, account: u32, peer: PeerId, title: &str, sender: &str, body: &str) {
        let cards = &mut self.alerts.cards;
        if cards.len() >= 3 {
            cards.pop_front();
        }
        cards.push_back(AlertCard {
            account,
            peer,
            title: title.to_owned(),
            sender: sender.to_owned(),
            body: body.chars().take(220).collect(),
            since: self.ctx.input(|i| i.time),
        });
        if crate::tray::window_hidden() {
            self.ctx.send_viewport_cmd_to(Self::alert_cards_id(), egui::ViewportCommand::Visible(true));
            self.ctx.request_repaint_of(Self::alert_cards_id());
        }
        self.ctx.request_repaint();
    }

    pub(super) fn alert_cards_view(&mut self) {
        let cards = &mut self.alerts.cards;
        if self.lock.on || self.settings.streamer_mode || !self.settings.notifications || self.settings.system_message_notifications {
            cards.clear();
            self.alerts.cards_ready = false;
            return;
        }
        let now = self.ctx.input(|i| i.time);
        cards.retain(|card| now - card.since < 12.0);
        let visible = !cards.is_empty();
        let mut dismiss = None;
        let mut open = None;
        let mut hide_all = false;
        let width = 340.0;
        let row_height = 80.0;
        let height = cards.len().max(1) as f32 * (row_height + 6.0) - 6.0 + if cards.len() > 1 { 31.0 } else { 0.0 };
        let size = vec2(width, height);
        let area = notification_work_area(&self.ctx);
        let position = area.right_bottom() - size - vec2(12.0, 12.0);
        let builder = egui::ViewportBuilder::default()
            .with_title(l!("Сповіщення KurumiGram", "KurumiGram notifications"))
            .with_decorations(false)
            .with_resizable(false)
            .with_active(false)
            .with_visible(visible)
            .with_taskbar(false)
            .with_window_level(egui::WindowLevel::AlwaysOnTop)
            .with_inner_size(size)
            .with_position(position.ceil());
        let id = Self::alert_cards_id();
        self.ctx.show_viewport_immediate(id, builder, |ui, _| {
            if ui.input(|i| i.viewport().close_requested()) {
                hide_all = true;
            }
            let dark = !glass::is_light();
            let surface = if dark { Color32::from_rgb(24, 31, 47) } else { Color32::from_rgb(244, 247, 252) };
            let background = if dark { Color32::from_rgb(13, 18, 29) } else { Color32::from_rgb(223, 231, 244) };
            let accent = if dark { Color32::from_rgb(137, 185, 255) } else { Color32::from_rgb(40, 85, 157) };
            let origin = ui.max_rect().min;
            ui.painter().rect_filled(ui.max_rect(), 0.0, background);
            let mut y = origin.y;
            if cards.len() > 1 {
                let r = Rect::from_min_size(origin, vec2(width, 25.0));
                ui.painter().rect_filled(r, 6.0, surface);
                let label = l!("Приховати всі", "Hide all notifications");
                let response = ui.interact(r, ui.scope_id().with("hide-all"), Sense::click());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.0), accent);
                hide_all |= response.clicked();
                y += 31.0;
            }
            for (index, card) in cards.iter().enumerate() {
                let row = Rect::from_min_size(pos2(origin.x, y), vec2(width, row_height));
                let close = Rect::from_min_size(row.right_top() + vec2(-33.0, 5.0), vec2(28.0, 28.0));
                let body = Rect::from_min_max(row.min, pos2(close.left(), row.bottom()));
                let resp = ui.interact(body, ui.scope_id().with(("open", index)), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &card.title));
                let fill = if resp.hovered() { surface.gamma_multiply(1.12) } else { surface };
                ui.painter().rect_filled(row, 7.0, fill);
                let avatar = (card.account == self.accounts.active).then(|| self.textures.get(&ImgKey::Avatar(card.peer))).flatten();
                glass::avatar(ui.painter(), row.left_center() + vec2(37.0, 0.0), 25.0, &card.title, card.peer.bot_api_dialog_id_unchecked(), None, avatar);
                let text_pos = row.left_top() + vec2(73.0, 11.0);
                ui.painter().galley(text_pos, elided(ui, &card.title, 15.0, ink(), width - 112.0), ink());
                let mut preview = LayoutJob {
                    wrap: TextWrapping { max_rows: 2, max_width: width - 92.0, overflow_character: Some('…'), ..Default::default() },
                    ..Default::default()
                };
                let font = FontId::proportional(13.0);
                if !card.sender.is_empty() {
                    preview.append(&format!("{}: ", card.sender), 0.0, egui::TextFormat::simple(font.clone(), accent));
                }
                preview.append(&card.body, 0.0, egui::TextFormat::simple(font, ink_dim()));
                let galley = ui.painter().layout_job(preview);
                let clip = Rect::from_min_max(text_pos + vec2(0.0, 25.0), row.right_bottom() - vec2(12.0, 6.0));
                ui.painter().with_clip_rect(clip).galley(clip.min, galley, ink_dim());
                let label = l!("Закрити сповіщення", "Dismiss notification");
                let button = ui.interact(close, ui.scope_id().with(("dismiss", index)), Sense::click()).on_hover_text(label);
                button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                icons::draw(ui.painter(), close.shrink(7.0), Icon::Close, if button.hovered() { ink() } else { ink_dim() });
                if button.clicked() { dismiss = Some(index); }
                if resp.clicked() {
                    dismiss = Some(index);
                    open = Some((card.account, card.peer));
                }
                y += row_height + 6.0;
            }
        });
        self.alerts.cards_ready = true;
        if hide_all {
            cards.clear();
        } else if let Some(index) = dismiss {
            cards.remove(index);
        }
        if let Some((account, peer)) = open {
            crate::tray::show_window();
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if account == self.accounts.active {
                self.open_chat(peer);
            } else {
                self.switch_account(account);
                self.alerts.pending_chat = Some(peer);
            }
        }
    }
}

#[cfg(windows)]
fn notification_work_area(ctx: &egui::Context) -> Rect {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW},
    };
    let mut area = RECT::default();
    if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) } != 0 {
        let scale = ctx.pixels_per_point();
        return Rect::from_min_max(pos2(area.left as f32 / scale, area.top as f32 / scale), pos2(area.right as f32 / scale, area.bottom as f32 / scale));
    }
    let size = ctx.input(|i| i.viewport().monitor_size).unwrap_or(vec2(1280.0, 720.0));
    Rect::from_min_size(pos2(0.0, 0.0), size - vec2(0.0, 46.0))
}
