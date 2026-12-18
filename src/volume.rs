//! Scroll-to-change-volume.
//!
//! Adjusts the volume of the app that is playing - its own slider in the
//! Windows Volume Mixer - so scrolling over the notch turns Spotify (or the
//! browser) up or down without touching anything else. If that app can't be
//! identified, it falls back to the system volume.

use std::time::{Duration, Instant};

use crate::apps::{app_names, matches, process_stem};
use windows::{
    core::Interface,
    Win32::Media::Audio::Endpoints::IAudioEndpointVolume,
    Win32::Media::Audio::{
        eMultimedia, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    },
    Win32::System::Com::{CoCreateInstance, CLSCTX_ALL},
    Win32::System::Threading::GetCurrentProcessId,
};

pub struct Volume {
    enumerator: Option<IMMDeviceEnumerator>,
    /// Sessions found for the last app, reused for a burst of scroll steps.
    cache: Option<(String, Instant, Vec<ISimpleAudioVolume>)>,
}

impl Volume {
    pub fn new() -> Self {
        Self { enumerator: None, cache: None }
    }

    /// Changes the playing app's volume by `delta` (e.g. 0.04 = 4%).
    /// Returns the new level (0..1) and whether it was the app (`true`) or the
    /// system volume (`false`). A `delta` of 0 only reads the level.
    /// Turning the volume up also unmutes; turning it down never does.
    pub fn nudge(&mut self, app: &str, delta: f32) -> Option<(f32, bool)> {
        let sessions = self.sessions_for(app);
        unsafe {
            if let Some(first) = sessions.first() {
                let level = (first.GetMasterVolume().ok()? + delta).clamp(0.0, 1.0);
                if delta != 0.0 {
                    for s in &sessions {
                        let _ = s.SetMasterVolume(level, std::ptr::null());
                        if delta > 0.0 {
                            let _ = s.SetMute(false, std::ptr::null());
                        }
                    }
                }
                return Some((level, true));
            }
            let ep = self.endpoint()?;
            let level = (ep.GetMasterVolumeLevelScalar().ok()? + delta).clamp(0.0, 1.0);
            if delta != 0.0 {
                let _ = ep.SetMasterVolumeLevelScalar(level, std::ptr::null());
                if delta > 0.0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
            Some((level, false))
        }
    }

    /// Whether the playing app is muted (the system volume if it can't be found).
    pub fn muted(&mut self, app: &str) -> Option<bool> {
        let sessions = self.sessions_for(app);
        let muted = unsafe {
            match sessions.first() {
                Some(first) => first.GetMute(),
                None => self.endpoint()?.GetMute(),
            }
        };
        muted.ok().map(|m| m.as_bool())
    }

    /// Mutes or unmutes the playing app (system volume if it can't be found).
    /// Returns the new state: true = muted.
    pub fn toggle_mute(&mut self, app: &str) -> Option<bool> {
        let sessions = self.sessions_for(app);
        unsafe {
            if let Some(first) = sessions.first() {
                let muted = !first.GetMute().ok()?.as_bool();
                for s in &sessions {
                    let _ = s.SetMute(muted, std::ptr::null());
                }
                return Some(muted);
            }
            let ep = self.endpoint()?;
            let muted = !ep.GetMute().ok()?.as_bool();
            let _ = ep.SetMute(muted, std::ptr::null());
            Some(muted)
        }
    }

    /// The default speakers' volume control.
    fn endpoint(&mut self) -> Option<IAudioEndpointVolume> {
        unsafe {
            self.enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?.Activate(CLSCTX_ALL, None).ok()
        }
    }

    fn enumerator(&mut self) -> Option<&IMMDeviceEnumerator> {
        if self.enumerator.is_none() {
            self.enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() };
        }
        self.enumerator.as_ref()
    }

    fn sessions_for(&mut self, app: &str) -> Vec<ISimpleAudioVolume> {
        if let Some((cached_app, at, sessions)) = &self.cache {
            if cached_app == app && at.elapsed() < Duration::from_secs(3) {
                return sessions.clone();
            }
        }
        let found = self.find_sessions(app).unwrap_or_default();
        self.cache = Some((app.to_string(), Instant::now(), found.clone()));
        found
    }

    fn find_sessions(&mut self, app: &str) -> Option<Vec<ISimpleAudioVolume>> {
        let names = app_names(app);
        let own_pid = unsafe { GetCurrentProcessId() };
        let mgr: IAudioSessionManager2 = unsafe {
            self.enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?.Activate(CLSCTX_ALL, None).ok()?
        };
        let list = unsafe { mgr.GetSessionEnumerator().ok()? };
        let count = unsafe { list.GetCount().ok()? };

        let mut matched = Vec::new();
        let mut active: Vec<(u32, ISimpleAudioVolume)> = Vec::new();
        for i in 0..count {
            let Ok(ctl) = (unsafe { list.GetSession(i) }) else { continue };
            let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
            let pid = unsafe { ctl2.GetProcessId().unwrap_or(0) };
            if pid == 0 || pid == own_pid {
                continue; // system sounds / ourselves
            }
            let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
            let exe = process_stem(pid).unwrap_or_default();
            if matches(&names, &exe) {
                matched.push(vol);
            } else if unsafe { ctl.GetState() }.is_ok_and(|s| s == AudioSessionStateActive) {
                active.push((pid, vol));
            }
        }
        if !matched.is_empty() {
            return Some(matched);
        }
        // Couldn't name it, but exactly one app is making sound: that's the one.
        let first_pid = active.first().map(|(p, _)| *p);
        if first_pid.is_some() && active.iter().all(|(p, _)| Some(*p) == first_pid) {
            return Some(active.into_iter().map(|(_, v)| v).collect());
        }
        None
    }
}
