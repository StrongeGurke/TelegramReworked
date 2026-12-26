//! Files on their way in and out.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use grammers_client::{
    Client, InvocationError,
    media::{Attribute, Downloadable},
    message::InputMessage,
    tl,
};

use crate::{
    audio::Voice,
    convert::*,
    files, image,
    image::Pixels,
    model::*,
    net::{Net, Res},
    player::Clip,
    secret,
    vault::Toggle,
};

const MAX_IMAGE: usize = 20 << 20;
/// Whatever is played or decrypted has to fit into memory.
const MAX_CLIP: usize = 160 << 20;
const MAX_SECRET: usize = 256 << 20;

/// Where the server keeps a file from a secret chat.
struct Sealed(Arc<secret::File>);

impl Downloadable for Sealed {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(tl::types::InputEncryptedFileLocation { id: self.0.id, access_hash: self.0.hash }.into())
    }

    fn size(&self) -> Option<usize> {
        Some(self.0.sealed_size as usize)
    }

    fn dc_id(&self) -> Option<i32> {
        Some(self.0.dc)
    }
}

fn stale(e: &InvocationError) -> bool {
    matches!(e, InvocationError::Rpc(r) if r.name.starts_with("FILE_REFERENCE") || r.name == "FILEREF_INVALID")
}

impl Net {
    /// References to files expire after a while. The message always knows a fresh one.
    async fn renew(&self, from: Option<(ChatId, i32)>) -> Option<Attachment> {
        let (chat, id) = from.filter(|f| f.0 < SECRET)?;
        let found = self.client().ok()?.get_messages_by_id(self.peer(chat).ok()?, &[id]).await.ok()?;
        message(&found.into_iter().flatten().next()?).media
    }

    /// Download something, however often it takes within reason.
    async fn fetch(&self, mut src: ImageSrc, from: Option<(ChatId, i32)>, max: usize) -> Res<Vec<u8>> {
        let mut last = InvocationError::Dropped("not tried");
        for wait in [0, 1, 4, 12] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            match self.fetch_once(&src, max).await {
                Err(e) if stale(&e) => {
                    let Some(a) = self.renew(from).await else { return Err(e) };
                    src = match (src, a.image) {
                        (ImageSrc::Size(_), Some(new)) => new,
                        _ => ImageSrc::Full(a.media),
                    };
                    last = e;
                }
                // The connection broke, or this server had a bad moment.
                Err(e) if !matches!(&e, InvocationError::Rpc(r) if r.code == 400) && !matches!(e, InvocationError::Dropped("too large")) => last = e,
                result => return result,
            }
        }
        Err(last)
    }

    async fn fetch_once(&self, src: &ImageSrc, max: usize) -> Res<Vec<u8>> {
        let _permit = self.downloads.acquire().await;
        let c = self.client()?;
        let mut it = match src {
            ImageSrc::Avatar(p) => c.iter_download(p),
            ImageSrc::Size(s) => c.iter_download(s),
            ImageSrc::Full(Source::Cloud(m)) => c.iter_download(&**m),
            ImageSrc::Full(Source::Secret(f)) => c.iter_download(&Sealed(f.clone())),
            ImageSrc::Here(b) => return Ok(b.to_vec()),
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = it.next().await? {
            bytes.extend(chunk);
            if bytes.len() > max {
                return Err(InvocationError::Dropped("too large"));
            }
        }
        if let ImageSrc::Full(Source::Secret(f)) = src {
            secret::open_file(&mut bytes, f).ok_or(InvocationError::Dropped("the file is damaged"))?;
        }
        Ok(bytes)
    }

    pub async fn image(&self, src: ImageSrc, from: Option<(ChatId, i32)>, side: u32) -> Option<Pixels> {
        let bytes = self.fetch(src, from, MAX_IMAGE).await.ok()?;
        tokio::task::spawn_blocking(move || image::decode(&bytes, side)).await.ok()?
    }

    pub async fn clip(&self, src: Source, from: (ChatId, i32), side: u32, once: bool) -> Option<Box<Clip>> {
        let bytes = self.fetch(ImageSrc::Full(src), Some(from), MAX_CLIP).await.ok()?;
        let open = move || if once { Clip::play(bytes, side) } else { Clip::open(bytes, side, false) };
        tokio::task::spawn_blocking(open).await.ok()?.map(Box::new)
    }

    pub async fn save_media(&self, c: &Client, media: Source, name: &str, from: (ChatId, i32)) -> Res {
        let dir = downloads_dir().ok_or(InvocationError::Dropped("no Downloads folder"))?;
        let path = files::free_path(&dir, name);
        let part = path.with_added_extension("part");
        let mut result = self.write_media(c, &media, name, &part).await;
        if result.as_ref().is_err_and(stale)
            && let Some(a) = self.renew(Some(from)).await
        {
            let _ = std::fs::remove_file(&part);
            result = self.write_media(c, &a.media, name, &part).await;
        }
        if result.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        result?;
        std::fs::rename(&part, &path)?;
        // FAT drives have no alternate streams; that must not fail the download.
        let _ = files::mark_of_the_web(&path);
        self.send(Ev::Saved(path));
        Ok(())
    }

    async fn write_media(&self, c: &Client, media: &Source, name: &str, part: &Path) -> Res {
        use tokio::io::AsyncWriteExt;
        self.send(Ev::Progress { name: name.into(), percent: 0 });
        let mut file = tokio::fs::File::create_new(part).await?;
        let media = match media {
            Source::Cloud(m) => m,
            secret => {
                // Decrypting needs all of it at once.
                file.write_all(&self.fetch(ImageSrc::Full(secret.clone()), None, MAX_SECRET).await?).await?;
                return Ok(file.flush().await?);
            }
        };
        let total = Downloadable::size(&**media).unwrap_or(0).max(1);
        let mut it = c.iter_download(&**media).chunk_size(512 * 1024);
        let (mut done, mut shown) = (0, 0);
        while let Some(chunk) = it.next().await? {
            file.write_all(&chunk).await?;
            done += chunk.len();
            let percent = (done * 100 / total).min(100) as u8;
            if percent > shown {
                shown = percent;
                self.send(Ev::Progress { name: name.into(), percent });
            }
        }
        file.flush().await?;
        Ok(())
    }

    /// The bytes of a photo without its hidden data, unless the user wants to keep that.
    /// `None`: it could not be removed, so the photo must not be sent.
    pub async fn clean_photo(&self, path: &Path) -> Res<Option<Vec<u8>>> {
        if tokio::fs::metadata(path).await?.len() > 200 << 20 {
            return Ok(None);
        }
        let bytes = tokio::fs::read(path).await?;
        Ok(if self.on(Toggle::KeepExif) { Some(bytes) } else { files::strip_metadata(&bytes) })
    }

    pub async fn send_file(&self, c: &Client, chat: ChatId, path: PathBuf) -> Res {
        const REFUSED: &str = "Photo not sent: its hidden data could not be removed";
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.send(Ev::Info(format!("Sending {name}")));
        let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let photo = matches!(&ext[..], "jpg" | "jpeg" | "png");
        // Camera file names carry dates and counters, so they are dropped too.
        let clean = if photo && !self.on(Toggle::KeepExif) { format!("photo.{ext}") } else { name };
        let bytes = if photo { self.clean_photo(&path).await? } else { None };
        if photo && bytes.is_none() {
            self.send(Ev::Error(REFUSED.into()));
            return Ok(());
        }
        if chat >= SECRET {
            let size = tokio::fs::metadata(&path).await?.len() as usize;
            if size > MAX_SECRET {
                self.send(Ev::Error("Files in secret chats can have up to 256 MB".into()));
                return Ok(());
            }
            let data = match bytes {
                Some(b) => b,
                None => tokio::fs::read(&path).await?,
            };
            let msg = self.send_secret(chat, "", None, Some((clean, photo, data, None))).await?;
            self.send(Ev::Sent { chat, tmp: 0, msg });
            return Ok(());
        }
        let peer = self.peer(chat)?;
        let msg = match bytes {
            Some(bytes) => {
                let up = c.upload_stream(&mut &bytes[..], bytes.len(), clean).await?;
                // Telegram accepts photos up to 10 MB; larger ones go as a file.
                if bytes.len() < 10 << 20 { InputMessage::new().photo(up) } else { InputMessage::new().document(up) }
            }
            None => InputMessage::new().document(c.upload_file(&path).await?),
        };
        let sent = c.send_message(peer, msg).await?;
        self.send(Ev::Sent { chat, tmp: 0, msg: message(&sent) });
        Ok(())
    }

    /// If it fails, the recording comes back so that nothing has to be said twice.
    pub async fn send_voice(&self, c: &Client, chat: ChatId, voice: Voice, reply: Option<i32>) -> Res {
        let result = async {
            if chat >= SECRET {
                let file = ("voice.ogg".into(), false, voice.ogg.clone(), Some((voice.secs, voice.wave.clone())));
                return self.send_secret(chat, "", reply, Some(file)).await;
            }
            let up = c.upload_stream(&mut &voice.ogg[..], voice.ogg.len(), "voice.ogg".into()).await?;
            let about = Attribute::Voice { duration: Duration::from_secs(voice.secs as u64), waveform: Some(voice.wave.clone()) };
            let msg = InputMessage::new().mime_type("audio/ogg").reply_to(reply).document(up).attribute(about);
            Ok(message(&c.send_message(self.peer(chat)?, msg).await?))
        };
        match result.await {
            Ok(msg) => self.send(Ev::Sent { chat, tmp: 0, msg }),
            Err(e) => {
                self.send(Ev::VoiceBack { chat, voice });
                return Err(e);
            }
        }
        Ok(())
    }
}
