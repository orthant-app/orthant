//! Interpret the platform's current launch-at-login status.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginItemStatus {
    Disabled,
    Enabled,
    RequiresApproval,
    Unsupported,
}

/// SMAppService reports notFound (3) before the first registration.
pub fn mac_status_from_raw(raw: isize) -> LoginItemStatus {
    match raw {
        0 | 3 => LoginItemStatus::Disabled,
        1 => LoginItemStatus::Enabled,
        2 => LoginItemStatus::RequiresApproval,
        _ => LoginItemStatus::Unsupported,
    }
}

/// A missing StartupApproved record leaves Run enabled. The registry adapter
/// must distinguish a missing value (None) from a read error (Unsupported).
pub fn windows_login_item_status(
    run_matches: bool,
    approved_bytes: Option<&[u8]>,
) -> LoginItemStatus {
    if !run_matches {
        return LoginItemStatus::Disabled;
    }
    match approved_bytes {
        Some([]) => LoginItemStatus::Unsupported,
        Some([first, ..]) if first & 1 != 0 => LoginItemStatus::RequiresApproval,
        _ => LoginItemStatus::Enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::{LoginItemStatus::*, *};

    #[test]
    fn mac_not_found_can_still_be_registered_and_unknown_statuses_are_unsupported() {
        for (raw, expected) in [
            (0, Disabled),
            (1, Enabled),
            (2, RequiresApproval),
            (3, Disabled),
            (-1, Unsupported),
            (4, Unsupported),
        ] {
            assert_eq!(mac_status_from_raw(raw), expected, "status {raw}");
        }
    }

    #[test]
    fn startup_approval_alone_never_enables_a_missing_or_different_executable() {
        for record in [None, Some(&[][..]), Some(&[2][..]), Some(&[3][..])] {
            assert_eq!(windows_login_item_status(false, record), Disabled);
        }
    }

    #[test]
    fn missing_approval_defaults_on_but_an_empty_record_cannot_be_interpreted() {
        assert_eq!(windows_login_item_status(true, None), Enabled);
        assert_eq!(windows_login_item_status(true, Some(&[])), Unsupported);
    }

    #[test]
    fn task_manager_and_settings_use_the_low_bit_of_the_first_byte() {
        let records: &[(&[u8], LoginItemStatus)] = &[
            (&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], Enabled),
            (
                &[3, 0, 0, 0, 0xf2, 0x54, 0xa6, 0xa8, 0xcc, 0x5a, 0xdd, 1],
                RequiresApproval,
            ),
            (&[0; 12], Enabled),
            (
                &[1, 0, 0, 0, 0xa7, 0x0e, 0x65, 0xc7, 0xcb, 0x5a, 0xdd, 1],
                RequiresApproval,
            ),
            (&[6, 0, 0, 0], Enabled),
            (&[7, 0, 0, 0], RequiresApproval),
            (&[2], Enabled),
            (&[3], RequiresApproval),
        ];
        for &(bytes, expected) in records {
            assert_eq!(
                windows_login_item_status(true, Some(bytes)),
                expected,
                "{bytes:?}"
            );
        }
    }
}
