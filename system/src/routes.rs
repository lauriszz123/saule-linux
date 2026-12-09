//! How a card's sound is led, for cards that play nothing until told.
//!
//! Most cards play as they wake. The codecs of small tablets do not: a
//! Realtek RT5640 behind Bay Trail's audio DSP has a hundred switches
//! between what is played and its speakers, all off. Desktop Linux sets
//! them with ALSA's use-case files (alsa-ucm-conf); here they are a file
//! per card in `/usr/share/saule/sound`, named as the kernel names the
//! card, flattened from those use cases:
//!
//!   [card]
//!   volume = DAC1                 the dial that is the volume
//!   [start]                       set once the card is found
//!   DAC MIXL INF1 Switch = on
//!   [speaker]  [speaker off]      one or the other as the headphone
//!   [headphones]  [headphones off]  socket says
//!   [microphone]                  the built-in one
//!
//! A value is `on` or `off`, a number, a share of the dial (`40%`), or
//! the name of one of a choice's items.

use std::fs;

/// Where the files are.
pub const FOLDER: &str = "/usr/share/saule/sound";

/// One control and what to set it to, as written.
pub type Setting = (String, String);

#[derive(Debug, Default, PartialEq)]
pub struct Routes {
    /// The dial that is the volume (`DAC1` for "DAC1 Playback Volume"),
    /// where the usual ones are not it.
    pub volume: Option<String>,
    pub start: Vec<Setting>,
    pub speaker: Vec<Setting>,
    pub speaker_off: Vec<Setting>,
    pub headphones: Vec<Setting>,
    pub headphones_off: Vec<Setting>,
    pub microphone: Vec<Setting>,
}

impl Routes {
    /// The settings to play through the headphones, or else the speaker:
    /// the other turned off first.
    pub fn playing_through(&self, headphones: bool) -> Vec<Setting> {
        if headphones {
            [self.speaker_off.clone(), self.headphones.clone()].concat()
        } else {
            [self.headphones_off.clone(), self.speaker.clone()].concat()
        }
    }
}

/// The file for the card the kernel calls `name`, if there is one.
pub fn of(name: &str) -> Option<Routes> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let text = fs::read_to_string(format!("{FOLDER}/{name}.conf")).ok()?;
    Some(parse(&text))
}

pub fn parse(text: &str) -> Routes {
    let mut routes = Routes::default();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let setting = (name.trim().to_string(), value.trim().to_string());
        match section.as_str() {
            "card" if setting.0 == "volume" => routes.volume = Some(setting.1),
            "start" => routes.start.push(setting),
            "speaker" => routes.speaker.push(setting),
            "speaker off" => routes.speaker_off.push(setting),
            "headphones" => routes.headphones.push(setting),
            "headphones off" => routes.headphones_off.push(setting),
            "microphone" => routes.microphone.push(setting),
            _ => {}
        }
    }
    routes
}

/// What `value` is as a number, for a control whose values run from
/// `min` to `max`: `on`/`off`, a number, or a share (`40%`). `None` for
/// an item's name, which the card has to be asked about.
pub fn number(value: &str, min: i64, max: i64) -> Option<i64> {
    match value {
        "on" | "true" => return Some(1),
        "off" | "false" => return Some(0),
        _ => {}
    }
    if let Some(share) = value.strip_suffix('%') {
        let share = share.trim().parse::<f64>().ok()?.clamp(0.0, 100.0);
        return Some(min + ((max - min) as f64 * share / 100.0).round() as i64);
    }
    value.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_reads_as_its_sections() {
        let routes = parse(
            "# a note\n[card]\nvolume = DAC1\n\n[start]\nDAC MIXL INF1 Switch = on\nIN1 Boost = 8\n\
             [speaker]\nSpeaker Switch = on\n[speaker off]\nSpeaker Switch = off\n\
             [headphones]\nHeadphone Switch = on\n[headphones off]\nHeadphone Switch = off\n\
             [microphone]\nStereo ADC2 Mux = DMIC1\n[something else]\nA = b\n",
        );
        assert_eq!(routes.volume.as_deref(), Some("DAC1"));
        assert_eq!(
            routes.start,
            vec![
                ("DAC MIXL INF1 Switch".into(), "on".into()),
                ("IN1 Boost".into(), "8".into())
            ]
        );
        assert_eq!(routes.microphone, vec![("Stereo ADC2 Mux".into(), "DMIC1".into())]);
        let through = routes.playing_through(true);
        assert_eq!(through[0], ("Speaker Switch".into(), "off".into()));
        assert_eq!(through[1], ("Headphone Switch".into(), "on".into()));
        let through = routes.playing_through(false);
        assert_eq!(through[0], ("Headphone Switch".into(), "off".into()));
        assert_eq!(through[1], ("Speaker Switch".into(), "on".into()));
    }

    #[test]
    fn values_are_switches_numbers_shares_or_names() {
        assert_eq!(number("on", 0, 1), Some(1));
        assert_eq!(number("off", 0, 1), Some(0));
        assert_eq!(number("71", 0, 127), Some(71));
        assert_eq!(number("0%", 10, 110), Some(10));
        assert_eq!(number("50%", 0, 39), Some(20));
        assert_eq!(number("DMIC1", 0, 1), None);
    }

    #[test]
    fn the_rt5640_file_has_every_part() {
        let text = include_str!("../../config/sound/bytcr-rt5640.conf");
        let routes = parse(text);
        assert_eq!(routes.volume.as_deref(), Some("DAC1"));
        assert!(routes.start.len() > 40);
        for part in [
            &routes.speaker,
            &routes.speaker_off,
            &routes.headphones,
            &routes.headphones_off,
            &routes.microphone,
        ] {
            assert!(!part.is_empty());
        }
    }
}
