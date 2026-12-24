use crate::log::Sink;
use crate::ui::theme::AccentColors;

/// `accentFromPalette`: the accent in `palette`, or none when it is shorter
/// than eight shades. Compiled everywhere, so it is tested on any machine.
fn accent_from_palette(palette: &[u8]) -> Option<AccentColors> {
    if palette.len() < 32 {
        return None;
    }
    let shade = |i: usize| {
        0xFF00_0000
            | (palette[i * 4] as u32) << 16
            | (palette[i * 4 + 1] as u32) << 8
            | palette[i * 4 + 2] as u32
    };
    Some(AccentColors {
        light: shade(4),
        dark: shade(1),
        link_light: Some(shade(5)),
        link_dark: Some(shade(0)),
    })
}

/// The accent the registry holds now, or none (no value, a short one, any
/// error: the theme then draws Windows' default blue).
#[cfg(target_os = "windows")]
fn accent() -> Option<AccentColors> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW};
    use windows::core::w;
    let mut data = [0u8; 64];
    let mut size = data.len() as u32;
    // SAFETY: `data` and `size` outlive the call, and `size` holds the
    // buffer's length in bytes, as `RegGetValueW` requires.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result != ERROR_SUCCESS {
        return None;
    }
    accent_from_palette(&data[..(size as usize).min(data.len())])
}

fn settings_unavailable(error: String, sink: &mut dyn Sink) -> (f32, bool) {
    sink.line(
        "UISettings: unavailable",
        &[
            ("error", error),
            ("fallback_text", "1.00".into()),
            ("fallback_reduce_motion", "false".into()),
        ],
    );
    (1.0, false)
}

fn scale(value: Result<f64, String>, sink: &mut dyn Sink) -> f32 {
    let error = match value {
        Ok(n) if n.is_finite() => return n.clamp(1.0, 2.25) as f32,
        Ok(n) => n.to_string(),
        Err(error) => error,
    };
    sink.line(
        "UISettings: text scale unavailable",
        &[("error", error), ("fallback", "1.00".into())],
    );
    1.0
}

#[cfg(target_os = "windows")]
pub(crate) use native::{Watch, read};

#[cfg(target_os = "windows")]
pub(crate) fn apply(cx: &mut gpui::App) {
    crate::platform::apply_appearance(cx, read(cx));
}

#[cfg(target_os = "windows")]
mod native {
    use super::{accent, scale, settings_unavailable};
    use crate::{log, platform::NativeEvent, ui::theme::Appearance};
    use async_channel::Sender;
    use gpui::App;
    use windows::{
        Foundation::TypedEventHandler,
        UI::ViewManagement::{UISettings, UISettingsAnimationsEnabledChangedEventArgs},
        core::IInspectable,
    };

    pub(crate) fn read(cx: &App) -> Appearance {
        let (text_scale, reduce_motion) = match UISettings::new() {
            Ok(settings) => {
                let text = settings
                    .TextScaleFactor()
                    .map_err(|error| error.to_string());
                let reduce_motion = match settings.AnimationsEnabled() {
                    Ok(enabled) => !enabled,
                    Err(error) => {
                        log::line(
                            "UISettings: animations unavailable",
                            &[("error", error.to_string())],
                        );
                        false
                    }
                };
                (scale(text, &mut log::Stdout), reduce_motion)
            }
            Err(error) => settings_unavailable(error.to_string(), &mut log::Stdout),
        };
        Appearance {
            dark: crate::platform::dark(cx),
            accent: accent(),
            text_scale,
            reduce_motion,
        }
    }

    #[derive(Default)]
    pub(crate) struct Watch {
        settings: Option<UISettings>,
        colors: Option<i64>,
        text: Option<i64>,
        animations: Option<i64>,
    }

    impl Watch {
        pub fn install(events: Sender<NativeEvent>) -> Self {
            let settings = match UISettings::new() {
                Ok(settings) => settings,
                Err(error) => {
                    log::line(
                        "UISettings: watch unavailable",
                        &[("error", error.to_string())],
                    );
                    return Self::default();
                }
            };
            // WinRT calls the handlers on worker threads. Only the sender
            // leaves the UI thread. The foreground pump does the reads.
            let motion_events = events.clone();
            let motion_changed = TypedEventHandler::<
                UISettings,
                UISettingsAnimationsEnabledChangedEventArgs,
            >::new(move |_, _| {
                let _ = motion_events.try_send(NativeEvent::AppearanceChanged);
                Ok(())
            });
            let changed = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
                let _ = events.try_send(NativeEvent::AppearanceChanged);
                Ok(())
            });
            let colors = settings
                .ColorValuesChanged(&changed)
                .inspect_err(|error| {
                    log::line(
                        "UISettings: color watch failed",
                        &[("error", error.to_string())],
                    )
                })
                .ok();
            let text = settings
                .TextScaleFactorChanged(&changed)
                .inspect_err(|error| {
                    log::line(
                        "UISettings: text watch failed",
                        &[("error", error.to_string())],
                    )
                })
                .ok();
            let animations = settings
                .AnimationsEnabledChanged(&motion_changed)
                .inspect_err(|error| {
                    log::line(
                        "UISettings: animations watch failed",
                        &[("error", error.to_string())],
                    )
                })
                .ok();
            Self {
                settings: Some(settings),
                colors,
                text,
                animations,
            }
        }
    }

    #[test]
    fn the_watch_registers_every_change() {
        let (tx, _rx) = async_channel::unbounded();
        let watch = Watch::install(tx);
        assert!(watch.settings.is_some());
        assert!(watch.colors.is_some());
        assert!(watch.text.is_some());
        assert!(watch.animations.is_some());
        drop(watch);
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            if let Some(settings) = &self.settings {
                if let Some(token) = self.colors {
                    let _ = settings.RemoveColorValuesChanged(token);
                }
                if let Some(token) = self.text {
                    let _ = settings.RemoveTextScaleFactorChanged(token);
                }
                if let Some(token) = self.animations {
                    let _ = settings.RemoveAnimationsEnabledChanged(token);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accent_reads() {
        assert_eq!(accent_from_palette(&[]), None);
        assert_eq!(accent_from_palette(&[0; 31]), None);
        let mut distinct: Vec<_> = (0..8u8)
            .flat_map(|i| [i * 16, i * 16 + 1, i * 16 + 2, 0x7f])
            .collect();
        distinct.extend([0; 4]);
        assert_eq!(
            accent_from_palette(&distinct),
            Some(AccentColors {
                light: 0xff404142,
                dark: 0xff101112,
                link_light: Some(0xff505152),
                link_dark: Some(0xff000102)
            })
        );
        for palette in [
            "99EBFF 4CC2FF 0091F8 0078D4 0067C0 003E92 001A68 F7630C",
            "FB9D8B F46762 EF2733 E81123 D20E1E 9E0912 6F0306 69797E",
            "FFE845 FFD52A FFC20D FFB900 E19D00 9B5D00 5C2100 00B294",
            "89F1A5 3AE872 14AE4C 10893E 0E7835 08521F 032E0B 00B7C3",
            "EFACF2 D95BE6 AB1DBE 881798 7B148B 5B0C6D 3F0451 BF0077",
            "E7E5E4 BDB9B8 8E8988 7A7574 696363 403B3A 1B1515 EA005E",
        ] {
            let shades: Vec<_> = palette
                .split_whitespace()
                .map(|hex| u32::from_str_radix(hex, 16).unwrap())
                .collect();
            let bytes: Vec<_> = shades
                .iter()
                .flat_map(|shade| (shade << 8).to_be_bytes())
                .collect();
            let opaque = |i: usize| 0xff000000 | shades[i];
            assert_eq!(
                accent_from_palette(&bytes),
                Some(AccentColors {
                    light: opaque(4),
                    dark: opaque(1),
                    link_light: Some(opaque(5)),
                    link_dark: Some(opaque(0)),
                }),
                "{palette}"
            );
        }
        #[cfg(target_os = "windows")]
        {
            let colors = accent();
            if let Some(colors) = colors {
                assert_eq!(colors.light >> 24, 255);
                assert_eq!(colors.dark >> 24, 255);
            }
            // A user without an AccentPalette still gets opaque fills.
            for dark in [false, true] {
                assert_eq!(crate::ui::theme::of(true, dark, colors).accent >> 24, 255);
            }
        }
    }

    #[test]
    fn settings_failure_logs_both_fallbacks_and_the_cause() {
        let mut lines = Vec::new();
        assert_eq!(
            settings_unavailable("creation failed".into(), &mut lines),
            (1.0, false)
        );
        assert_eq!(
            lines,
            [
                r#"[orthant] UISettings: unavailable error="creation failed" fallback_text=1.00 fallback_reduce_motion=false"#
            ]
        );
    }

    #[test]
    fn the_text_size_reads() {
        let mut lines = Vec::new();
        assert_eq!(scale(Err("read failed".into()), &mut lines), 1.0);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("read failed"), "{}", lines[0]);
        for (raw, expected) in [(0.5, 1.), (1.75, 1.75), (3., 2.25)] {
            assert_eq!(scale(Ok(raw), &mut lines), expected);
        }
        #[cfg(target_os = "windows")]
        {
            let cx = gpui::TestAppContext::build(gpui::TestDispatcher::new(0), None);
            cx.update(|cx| assert!((1.0..=2.25).contains(&read(cx).text_scale)));
        }
    }
}
