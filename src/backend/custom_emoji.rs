//! Custom emoji inside message text (`messages.getCustomEmojiDocuments`): the documents are
//! looked up in batches and their pictures go through the loader as `ImgKey::Emoji`.

use grammers_client::tl;

use super::loader::DocLoc;
use super::{Cmd, EMOJI_PT, Emitter, Ev, ImgKey, Loader, ReactionArtwork, ReactionChoice, ReactionPack, Worker};
use crate::i18n::lf;

/// The server answers at most this many documents per request.
const BATCH: usize = 200;

impl Worker {
    pub(super) fn load_recent_reactions(&self) {
        let Ok(client) = self.client() else { return };
        let out = self.out.clone();
        tokio::spawn(async move {
            let Ok(tl::enums::messages::Reactions::Reactions(result)) =
                client.invoke(&tl::functions::messages::GetRecentReactions { limit: 40, hash: 0 }).await else { return };
            let recent = result.reactions.into_iter().filter_map(|reaction| match reaction {
                tl::enums::Reaction::Emoji(e) => Some(ReactionChoice::Standard(e.emoticon)),
                tl::enums::Reaction::CustomEmoji(e) => Some(ReactionChoice::Custom { id: e.document_id, alt: "◈".into() }),
                _ => None,
            }).collect();
            out.send(Ev::ReactionTabs { recent });
        });
    }

    pub(super) fn load_reaction_tabs(&self) {
        self.load_recent_reactions();
        let Ok(client) = self.client() else { return };
        let out = self.out.clone();
        tokio::spawn(async move {
            let Ok(tl::enums::messages::AllStickers::Stickers(result)) =
                client.invoke(&tl::functions::messages::GetEmojiStickers { hash: 0 }).await else { return };
            let packs = result.sets.into_iter().filter_map(|tl::enums::StickerSet::Set(set)|
                (!set.archived && set.emojis).then_some(ReactionPack {
                    id: set.id, access_hash: set.access_hash, title: set.title, thumb: set.thumb_document_id,
                })).collect();
            out.send(Ev::ReactionPacks(packs));
        });
    }

    pub(super) fn load_emoji_reaction_pack(&self, id: i64, access_hash: i64) -> Result<(), String> {
        let client = self.client()?;
        let out = self.out.clone();
        tokio::spawn(async move {
            let req = tl::functions::messages::GetStickerSet {
                stickerset: tl::types::InputStickerSetId { id, access_hash }.into(), hash: 0,
            };
            let items = match client.invoke(&req).await {
                Ok(tl::enums::messages::StickerSet::Set(set)) => Some(set.documents.into_iter().filter_map(|doc| {
                    let tl::enums::Document::Document(doc) = doc else { return None };
                    let alt = doc.attributes.iter().find_map(|attribute| match attribute {
                        tl::enums::DocumentAttribute::CustomEmoji(emoji) => Some(emoji.alt.clone()),
                        _ => None,
                    })?;
                    Some(ReactionChoice::Custom { id: doc.id, alt })
                }).collect()),
                _ => None,
            };
            out.send(Ev::ReactionPackLoaded { id, items });
        });
        Ok(())
    }

    /// Preload the official artwork for the right-click strip after authorization.
    pub(super) fn load_reaction_artwork(&self, expanded: bool) {
        let (Ok(client), Some(loader)) = (self.client(), self.loader.clone()) else { return };
        let out = self.out.clone();
        tokio::spawn(async move {
            let result = client.invoke(&tl::functions::messages::GetAvailableReactions { hash: 0 }).await;
            let Ok(tl::enums::messages::AvailableReactions::Reactions(list)) = result else {
                out.send(Ev::ReactionArtwork { artwork: Vec::new(), expanded });
                return;
            };
            let mut artwork = Vec::new();
            for item in list.reactions {
                let tl::enums::AvailableReaction::Reaction(item) = item;
                let key = item.reaction.trim_end_matches('\u{fe0f}');
                if item.inactive || item.premium || (!expanded && !crate::emoji::MESSAGE_QUICK_REACTIONS.contains(&key)) {
                    continue;
                }
                let tl::enums::Document::Document(icon) = item.static_icon else { continue };
                let icon_id = icon.id;
                let file = format!("ste-reaction-{icon_id}.img");
                loader.fetch(ImgKey::Emoji(icon_id), file, EMOJI_PT, DocLoc { doc: icon, thumb: String::new() });
                let appear = reaction_animation(&loader, &out, item.appear_animation, "appear");
                let poster = reaction_animation(&loader, &out, item.select_animation, "select");
                // The heart's selector animation can be nearly static.
                let select = if key == "❤" {
                    item.center_icon.and_then(|doc| reaction_animation(&loader, &out, doc, "center"))
                        .or(poster)
                } else {
                    poster
                };
                artwork.push(ReactionArtwork { emoji: key.to_owned(), title: item.title, icon: icon_id, poster, appear, select });
            }
            out.send(Ev::ReactionArtwork { artwork, expanded });
        });
    }

    pub(super) async fn custom_emoji_cmd(&mut self, cmd: Cmd) -> Result<(), String> {
        let Cmd::LoadCustomEmoji(ids) = cmd else { return Ok(()) };
        let client = self.client()?;
        let Some(loader) = self.loader.clone() else { return Ok(()) };
        let out = self.out.clone();
        tokio::spawn(async move {
            for chunk in ids.chunks(BATCH) {
                let req = tl::functions::messages::GetCustomEmojiDocuments { document_id: chunk.to_vec() };
                match client.invoke(&req).await {
                    Ok(docs) => {
                        for doc in docs {
                            if let tl::enums::Document::Document(d) = doc
                                && let Some(thumb) = picture(&d)
                            {
                                // "st…" counts as stickers in Data and storage.
                                let video = d.mime_type == "video/webm";
                                let file = if video { format!("ste-emoji-{}.webm", d.id) }
                                    else { format!("ste{}{}.img", d.id, if thumb.is_empty() { "" } else { "_t" }) };
                                if video || d.mime_type == "application/x-tgsticker" {
                                    // The loader writes the file before its first frame reaches the UI.
                                    out.send(Ev::CustomEmojiFile { id: d.id, path: crate::platform::data_dir().join("cache").join(&file) });
                                }
                                loader.fetch(ImgKey::Emoji(d.id), file, EMOJI_PT, DocLoc { doc: d, thumb });
                            }
                        }
                    }
                    // The fallback emoji stays in the text: nothing is lost.
                    Err(e) => super::log_error(&lf!("Власні емодзі: {e}", "Custom emoji: {e}")),
                }
            }
        });
        Ok(())
    }
}

fn reaction_animation(loader: &Loader, out: &Emitter, document: tl::enums::Document, phase: &str) -> Option<i64> {
    let tl::enums::Document::Document(doc) = document else { return None };
    if doc.mime_type != "application/x-tgsticker" {
        return None;
    }
    let id = doc.id;
    let file = format!("ste-reaction-{phase}-{id}.tgs");
    out.send(Ev::CustomEmojiFile { id, path: crate::platform::data_dir().join("cache").join(&file) });
    loader.fetch(ImgKey::Emoji(id), file, EMOJI_PT, DocLoc { doc, thumb: String::new() });
    Some(id)
}

/// What to download for a still picture: `""` is the file itself (webp, or `.tgs` whose first
/// frame `loader::decode` draws), otherwise a thumbnail size of a video emoji.
fn picture(d: &tl::types::Document) -> Option<String> {
    match d.mime_type.as_str() {
        "image/webp" | "application/x-tgsticker" | "video/webm" => Some(String::new()),
        _ => d.thumbs.iter().flatten().find_map(|t| match t {
            tl::enums::PhotoSize::Size(s) => Some(s.r#type.clone()),
            _ => None,
        }),
    }
}
