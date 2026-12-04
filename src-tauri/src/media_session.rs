//! What Windows' media flyout shows: the current media session (Spotify, a
//! browser tab, Media Player…), and play/pause/next/previous sent to it.
//! Behind a trait; tests use fakes and never construct `SystemSessions`.

/// The current media session, as Windows reports it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// The player's app id (`Spotify.exe`, `MSEdge`, `Microsoft.ZuneMusic_…!Microsoft.ZuneMusic`).
    pub app: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    PlayPause,
    Next,
    Previous,
}

pub trait Sessions: Send + Sync {
    /// The current session, or `None` when nothing reports one. Blocks briefly.
    fn current(&self) -> Result<Option<Session>, String>;
    /// Sends `action` to the current session; `false` when there is none or
    /// the player refused it.
    fn send(&self, action: Action) -> Result<bool, String>;
}

/// The real thing. Never use in tests.
pub struct SystemSessions;

impl SystemSessions {
    fn session() -> windows::core::Result<windows::Media::Control::GlobalSystemMediaTransportControlsSession> {
        use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager as Manager;
        Manager::RequestAsync()?.get()?.GetCurrentSession()
    }
}

impl Sessions for SystemSessions {
    fn current(&self) -> Result<Option<Session>, String> {
        use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status;
        // No current session reads as an error (a null object): nothing plays.
        let Ok(session) = Self::session() else { return Ok(None) };
        let props = session.TryGetMediaPropertiesAsync().and_then(|op| op.get()).map_err(|e| e.message())?;
        let playing = session
            .GetPlaybackInfo()
            .and_then(|info| info.PlaybackStatus())
            .is_ok_and(|status| status == Status::Playing);
        Ok(Some(Session {
            title: props.Title().map(|s| s.to_string()).unwrap_or_default(),
            artist: props.Artist().map(|s| s.to_string()).unwrap_or_default(),
            playing,
            app: session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default(),
        }))
    }

    fn send(&self, action: Action) -> Result<bool, String> {
        let Ok(session) = Self::session() else { return Ok(false) };
        let op = match action {
            Action::PlayPause => session.TryTogglePlayPauseAsync(),
            Action::Next => session.TrySkipNextAsync(),
            Action::Previous => session.TrySkipPreviousAsync(),
        };
        op.and_then(|op| op.get()).map_err(|e| e.message())
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::sync::Mutex;

    /// A session to report, and the actions sent.
    #[derive(Default)]
    pub struct FakeSessions {
        pub session: Mutex<Option<Session>>,
        pub sent: Mutex<Vec<Action>>,
    }

    impl Sessions for FakeSessions {
        fn current(&self) -> Result<Option<Session>, String> {
            Ok(self.session.lock().unwrap().clone())
        }

        fn send(&self, action: Action) -> Result<bool, String> {
            let there = self.session.lock().unwrap().is_some();
            if there {
                self.sent.lock().unwrap().push(action);
            }
            Ok(there)
        }
    }

    /// Reads the real session: run by hand with something playing.
    #[test]
    #[ignore]
    fn reads_the_real_session() {
        println!("{:?}", SystemSessions.current());
    }
}
