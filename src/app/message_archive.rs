//! Local text history and per-account controls for automatic receipts.

use super::*;
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

const RETENTION: i64 = 7 * 24 * 60 * 60;
const MAX_ENTRIES: usize = 300;
const MAX_VERSIONS: usize = 8;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Prefs {
    pub(super) keep_deleted: bool,
    pub(super) keep_edits: bool,
    pub(super) hide_read: bool,
    pub(super) hide_typing: bool,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    message: Msg,
    deleted: bool,
    versions: Vec<String>,
    updated: i64,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct MessageArchive {
    pub(super) prefs: Prefs,
    entries: Vec<Entry>,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    next_cleanup: i64,
    #[serde(skip)]
    recent: std::collections::VecDeque<Msg>,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_secs() as i64)
}

pub(super) fn deletion_matches(target: Option<PeerId>, peer: PeerId) -> bool {
    target.map_or_else(
        || peer.bot_api_dialog_id_unchecked() >= -1_000_000_000_000,
        |target| target == peer,
    )
}

fn eligible(m: &Msg) -> bool {
    m.archivable
        && m.id > 0
        && !m.out
        && !m.text.is_empty()
        && !m.photo
        && m.media.is_none()
        && m.sticker.is_none()
        && m.file.is_none()
        && m.contact.is_none()
        && m.geo.is_none()
        && m.poll.is_none()
        && !m.rich
}

impl MessageArchive {
    pub(super) fn load(account: u32) -> Self {
        let path = accounts::session_path(account).with_file_name("message-archive.json");
        let mut archive = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default();
        archive.path = Some(path);
        if archive.prune() {
            archive.save();
        }
        archive
    }

    pub(super) fn prune(&mut self) -> bool {
        let before = self.entries.len();
        let cutoff = now() - RETENTION;
        self.entries.retain(|entry| entry.updated >= cutoff);
        before != self.entries.len()
    }

    pub(super) fn save(&self) {
        let Some(path) = &self.path else { return };
        let Some(dir) = path.parent() else { return };
        let Ok(bytes) = serde_json::to_vec(self) else {
            return;
        };
        let temporary = path.with_extension("tmp");
        let written = fs::create_dir_all(dir)
            .and_then(|_| fs::write(&temporary, bytes))
            .and_then(|_| {
                crate::backend::make_private(&temporary);
                fs::rename(&temporary, path)
            });
        if written.is_err() {
            crate::errlog::record("Could not write the local message archive");
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.recent.clear();
        self.save();
    }

    pub(super) fn clear_peer(&mut self, peer: PeerId) {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.message.peer != peer);
        self.recent.retain(|m| m.peer != peer);
        if self.entries.len() != before {
            self.save();
        }
    }

    pub(super) fn forget(&mut self) {
        self.prefs = Prefs::default();
        self.entries.clear();
        self.recent.clear();
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
            let _ = fs::remove_file(path.with_extension("tmp"));
        }
    }

    fn entry(&mut self, m: &Msg) -> &mut Entry {
        self.prune();
        if let Some(index) = self
            .entries
            .iter()
            .position(|e| e.message.peer == m.peer && e.message.id == m.id)
        {
            let mut entry = self.entries.remove(index);
            entry.updated = now();
            self.entries.push(entry);
        } else {
            if self.entries.len() >= MAX_ENTRIES {
                self.entries.remove(0);
            }
            let mut message = Msg::placeholder(m.peer);
            message.id = m.id;
            message.text.clone_from(&m.text);
            message.sender.clone_from(&m.sender);
            message.time.clone_from(&m.time);
            message.day.clone_from(&m.day);
            message.ts = m.ts;
            message.topic = m.topic;
            self.entries.push(Entry {
                message,
                deleted: false,
                versions: Vec::new(),
                updated: now(),
            });
        }
        let last = self.entries.len() - 1;
        &mut self.entries[last]
    }

    pub(super) fn record_edit(&mut self, before: &Msg, after: &Msg) {
        if self.prefs.keep_edits && eligible(before) && eligible(after) && before.text != after.text
        {
            let entry = self.entry(before);
            if entry.versions.len() >= MAX_VERSIONS {
                entry.versions.remove(0);
            }
            entry.versions.push(before.text.clone());
            entry.message.text.clone_from(&after.text);
            self.save();
        }
    }

    pub(super) fn remember_live(&mut self, m: &Msg) {
        self.recent
            .retain(|old| old.peer != m.peer || old.id != m.id);
        if (self.prefs.keep_deleted || self.prefs.keep_edits) && eligible(m) {
            if self.recent.len() >= MAX_ENTRIES {
                self.recent.pop_front();
            }
            self.recent.push_back(m.clone());
        }
    }

    pub(super) fn edit_live(&mut self, m: &Msg, old: Option<&Msg>) {
        let old = old.cloned().or_else(|| {
            self.recent
                .iter()
                .find(|old| old.peer == m.peer && old.id == m.id)
                .cloned()
        });
        if let Some(old) = old {
            self.record_edit(&old, m);
        }
        self.remember_live(m);
    }

    pub(super) fn delete_live(&mut self, peer: Option<PeerId>, ids: &[i32], chats: &[ChatInfo]) {
        let mut deleted = Vec::new();
        self.recent.retain(|m| {
            if !deletion_matches(peer, m.peer) || !ids.contains(&m.id) {
                return true;
            }
            if !chats
                .iter()
                .any(|chat| chat.id == m.peer && chat.noforwards)
            {
                deleted.push(m.clone());
            }
            false
        });
        for mut m in deleted {
            if !self.deleted(&m) {
                self.record_delete(&mut m);
            }
        }
    }

    pub(super) fn record_delete(&mut self, m: &mut Msg) -> bool {
        if m.local_deleted {
            return true;
        }
        if !self.prefs.keep_deleted || !eligible(m) {
            return false;
        }
        let entry = self.entry(m);
        entry.deleted = true;
        entry.message.local_deleted = true;
        entry.message.text.clone_from(&m.text);
        *m = entry.message.clone();
        true
    }

    pub(super) fn deleted(&self, m: &Msg) -> bool {
        self.entries
            .iter()
            .any(|e| e.deleted && e.message.peer == m.peer && e.message.id == m.id)
    }

    fn versions(&self, m: &Msg) -> &[String] {
        self.entries
            .iter()
            .find(|e| e.message.peer == m.peer && e.message.id == m.id)
            .map_or(&[], |e| e.versions.as_slice())
    }

    pub(super) fn show_versions(&self, ui: &mut Ui, m: &Msg) {
        let versions = self.versions(m);
        if !versions.is_empty() {
            egui::CollapsingHeader::new(l!("Історія редагувань", "Edit history"))
                .id_salt((m.peer, m.id))
                .show(ui, |ui| {
                    for version in versions.iter().rev() {
                        ui.label(version.as_str());
                    }
                });
        }
    }

    pub(super) fn restore_page(
        &self,
        peer: PeerId,
        topic: Option<i32>,
        msgs: &mut Vec<Msg>,
        older: bool,
    ) {
        let min = msgs.first().map_or(i32::MIN, |m| m.id);
        let max = if older {
            msgs.last().map_or(i32::MIN, |m| m.id)
        } else {
            i32::MAX
        };
        msgs.extend(
            self.entries
                .iter()
                .filter(|e| {
                    e.deleted
                        && e.message.peer == peer
                        && topic.is_none_or(|id| e.message.topic_id() == id)
                        && (min..=max).contains(&e.message.id)
                })
                .map(|e| e.message.clone()),
        );
        msgs.sort_by_key(|m| m.id);
        msgs.dedup_by_key(|m| m.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Msg {
        let mut m = Msg::placeholder(PeerId::from_bot_api_dialog_id(100).expect("valid peer"));
        m.id = 9;
        m.archivable = true;
        m.text = "before".into();
        m
    }

    #[test]
    fn archives_opt_in_text_across_history_refresh() {
        let mut archive = MessageArchive::default();
        let mut m = message();
        assert!(!archive.record_delete(&mut m));
        archive.prefs.keep_deleted = true;
        archive.prefs.keep_edits = true;
        let mut edited = m.clone();
        edited.text = "after".into();
        archive.record_edit(&m, &edited);
        assert_eq!(archive.versions(&m), ["before"]);
        assert!(archive.record_delete(&mut edited));
        assert!(archive.deleted(&edited));
        let mut refreshed = Vec::new();
        archive.restore_page(m.peer, None, &mut refreshed, false);
        assert_eq!(refreshed[0].text, "after");
        archive.clear();
        assert!(!archive.deleted(&edited));
    }

    #[test]
    fn excludes_messages_without_server_archive_eligibility() {
        let mut archive = MessageArchive::default();
        archive.prefs.keep_deleted = true;
        let mut m = message();
        m.archivable = false;
        assert!(!archive.record_delete(&mut m));
    }

    #[test]
    fn archives_recently_received_text_from_an_unopened_chat() {
        let mut archive = MessageArchive::default();
        archive.prefs.keep_deleted = true;
        let m = message();
        archive.remember_live(&m);
        archive.delete_live(None, &[m.id], &[]);
        assert!(archive.deleted(&m));
        assert!(archive.recent.is_empty());
    }

    #[test]
    fn ghost_mode_preserves_unread_and_suppresses_demo_typing() {
        let receiver = std::sync::mpsc::channel().1;
        let mut app = App::fresh(
            egui::Context::default(),
            Settings::default(),
            None,
            receiver,
        );
        let (_, chats, history) = demo::data();
        let peer = PeerId::user_unchecked(1);
        app.demo = true;
        app.chats = chats;
        app.history = history;
        let unread = app.chat_mut(peer).expect("demo chat").unread;
        assert!(unread > 0);

        app.message_archive.prefs.hide_read = true;
        app.message_archive.prefs.hide_typing = true;
        app.open_chat(peer);
        assert_eq!(app.chat_mut(peer).expect("demo chat").unread, unread);
        app.send(Cmd::Typing(peer));
        assert!(!app.typing.contains_key(&peer));
        app.message_archive.prefs.hide_typing = false;
        app.send(Cmd::Typing(peer));
        assert!(app.typing.contains_key(&peer));
        app.apply_chat(peer, ChatAction::Read);
        assert_eq!(app.chat_mut(peer).expect("demo chat").unread, 0);
    }
}

impl App {
    pub(super) fn prune_message_archive(&mut self) {
        let current = now();
        if current < self.message_archive.next_cleanup {
            return;
        }
        self.message_archive.next_cleanup = current + 60;
        if self.message_archive.prune() {
            self.message_archive.save();
        }
        let archive = &self.message_archive;
        for messages in self.history.values_mut() {
            messages.retain(|m| !m.local_deleted || archive.deleted(m));
        }
    }

    pub(super) fn clear_message_archive(&mut self) {
        for messages in self.history.values_mut() {
            messages.retain(|m| !m.local_deleted);
        }
        self.message_archive.clear();
        self.scroll.row_h.borrow_mut().clear();
    }

    pub(super) fn demo_archive_event(&mut self, delete: bool) {
        let Some(peer) = self.selected else { return };
        let mut sample = Msg::placeholder(peer);
        sample.id = if delete { 2_000_000_001 } else { 2_000_000_000 };
        sample.archivable = true;
        sample.text = l!("Початковий текст демо", "Original demo text").into();
        let list = self.history.entry(peer).or_default();
        list.retain(|m| m.id != sample.id);
        list.push(sample.clone());
        list.sort_by_key(|m| m.id);
        if delete {
            self.push_event(Ev::Deleted {
                ids: vec![sample.id],
                peer: Some(peer),
            });
        } else {
            sample.text = l!("Відредагований текст демо", "Edited demo text").into();
            sample.edited = true;
            self.push_event(Ev::Edited(sample));
        }
        self.scroll.to_bottom = true;
        self.settings_open = false;
    }
}
