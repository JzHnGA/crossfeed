//! iOS audio session: "playback" category so Crossfeed keeps playing with
//! the screen locked or the app in the background (with the `audio`
//! background mode) and ignores the ring/silent switch, like a music app.

use objc2_avf_audio::{AVAudioSession, AVAudioSessionCategoryPlayback};

pub fn activate() -> Result<(), crate::Error> {
    unsafe {
        let s = AVAudioSession::sharedInstance();
        let cat = AVAudioSessionCategoryPlayback.ok_or("AVAudioSessionCategoryPlayback unavailable")?;
        s.setCategory_error(cat).map_err(|e| format!("audio session category: {}", e.localizedDescription()))?;
        s.setActive_error(true).map_err(|e| format!("audio session activation: {}", e.localizedDescription()))?;
    }
    Ok(())
}
