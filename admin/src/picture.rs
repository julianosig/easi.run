//! A running session's screen as it is now, as one small picture: what the dashboard shows of a session it is about to
//! open, dimmed under its shimmer, until the session's own stream draws (client/src/ui/pictures.ts). The display is
//! attached to as a replay's recorder is (`Link::Archive`), at half the screen's size and a coarse quality, and its
//! first frame taken: one AV1 keyframe, which the page decodes as it does its stream's. Nothing of the display changes
//! for it, and nothing is kept.
//!
//! Light on purpose: a few at a time for the whole admin, each bounded in time and size, and asked for by the page only
//! as a person is about to open a session (see `prefetchPicture`), never on a schedule.

use std::path::Path;
use std::time::Duration;

use display_protocol::frame::{Archive, FrameReader, Link};
use display_protocol::{CODEC_AV1, Direction, Message};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// Half the screen's size, at the replays' coarsest quality: it stands in for a moment, dimmed.
pub const ARCHIVE: Archive = Archive { scale: 50, crf: 55 };
/// How long taking one may take, its turn included: past it, the session's own stream is as near.
pub const DEADLINE: Duration = Duration::from_secs(3);
/// The largest keyframe taken: a half-size screen at that quality comes far below.
const MAX_PICTURE: usize = 2 * 1024 * 1024;
/// Pictures taken at once, for the whole admin: each starts an encoder in its session's display.
const AT_ONCE: usize = 2;
static TURN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(AT_ONCE);
/// The displays a picture is being taken of: one at a time for each (two encoders starting in one display queue for
/// its encoders' lifecycle lock, which its live encodes then wait behind).
static TAKING: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// A display's place in [`TAKING`], given back when dropped.
struct Taking(std::path::PathBuf);

impl Taking {
    fn of(path: &Path) -> Option<Taking> {
        let mut taking = TAKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if taking.iter().any(|p| p == path) {
            return None;
        }
        taking.push(path.to_owned());
        Some(Taking(path.to_owned()))
    }
}

impl Drop for Taking {
    fn drop(&mut self) {
        TAKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|p| *p != self.0);
    }
}

/// Takes the screen of the display at `path`, as `viewer`: its first keyframe, a whole AV1 temporal unit with its
/// sequence header. None when one of it is being taken already, no turn came, or the display gave none, within
/// [`DEADLINE`], or the session was `ending` when its turn came.
pub async fn take(path: &Path, viewer: u64, ending: impl Fn() -> bool) -> Option<Vec<u8>> {
    let _alone = Taking::of(path)?;
    tokio::time::timeout(DEADLINE, async {
        let _turn = TURN.acquire().await.ok()?;
        if ending() {
            return None;
        }
        first_keyframe(path, viewer).await
    })
    .await
    .ok()
    .flatten()
}

async fn first_keyframe(path: &Path, viewer: u64) -> Option<Vec<u8>> {
    let mut display = UnixStream::connect(path).await.ok()?;
    let hello = Message::Hello { version: display_protocol::VERSION, codecs: CODEC_AV1 };
    for link in [Link::Attach { viewer }, Link::Archive(ARCHIVE), Link::Relay(hello)] {
        display.write_all(&link.encode()).await.ok()?;
    }
    let mut frames = FrameReader::new(Direction::ServerToClient);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut read = 0usize;
    loop {
        let n = display.read(&mut chunk).await.ok().filter(|&n| n > 0)?;
        read += n;
        if read > MAX_PICTURE + 64 * 1024 {
            return None;
        }
        frames.push(&chunk[..n]).ok()?;
        while let Some(body) = frames.next_body().ok()? {
            if let Ok(Link::Relay(Message::Video { keyframe: true, payload, .. })) =
                Link::decode(&body, Direction::ServerToClient)
            {
                return (payload.len() <= MAX_PICTURE).then_some(payload);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_quality_is_one_the_display_takes() {
        assert!(ARCHIVE.valid());
    }

    #[test]
    fn one_display_s_picture_is_taken_once_at_a_time_and_others_alongside() {
        let (one, other) = (Path::new("/run/streams/a/display.sock"), Path::new("/run/streams/b/display.sock"));
        let taking = Taking::of(one).expect("none taken yet");
        assert!(Taking::of(one).is_none(), "the same display, at once");
        assert!(Taking::of(other).is_some(), "another display");
        drop(taking);
        assert!(Taking::of(one).is_some(), "once the first is done");
    }
}
