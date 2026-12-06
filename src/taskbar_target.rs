//! Selection policy: a saved monitor is an identity, never an enumeration slot.
pub struct Candidate {
    pub device: Option<String>,
}

pub fn select(
    candidates: &[Candidate],
    saved_device: Option<&str>,
    legacy_index: usize,
) -> Option<usize> {
    if let Some(device) = saved_device {
        // Missing/temporarily unqueryable displays must not select a substitute.
        return candidates
            .iter()
            .position(|c| c.device.as_deref() == Some(device));
    }
    // Only old settings without a device identity use the index, once.
    candidates
        .get(legacy_index)
        .filter(|c| c.device.is_some())
        .map(|_| legacy_index)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn panel(name: &str, _primary: bool) -> Candidate {
        Candidate {
            device: Some(name.to_string()),
        }
    }
    #[test]
    fn saved_monitor_survives_reordering_and_partial_enumeration() {
        let full = [panel("SECOND", false), panel("MAIN", true)];
        let reversed = [panel("MAIN", true), panel("SECOND", false)];
        let partial = [panel("SECOND", false)];
        assert_eq!(select(&full, Some("MAIN"), 1), Some(1));
        assert_eq!(select(&reversed, Some("MAIN"), 1), Some(0));
        assert_eq!(select(&partial, Some("MAIN"), 1), None);
        assert_eq!(select(&[], Some("MAIN"), 1), None);
        assert_eq!(select(&full, Some("MAIN"), 999), Some(1));
    }
    #[test]
    fn missing_secondary_does_not_fall_back_to_primary() {
        assert_eq!(select(&[panel("MAIN", true)], Some("SECOND"), 0), None);
        let unknown = [Candidate { device: None }];
        assert_eq!(select(&unknown, Some("MAIN"), 0), None);
        assert_eq!(select(&unknown, None, 0), None);
    }
    #[test]
    fn legacy_index_is_not_clamped_onto_another_monitor() {
        let partial = [panel("SECOND", false)];
        assert_eq!(select(&partial, None, 1), None);
        assert_eq!(select(&partial, None, 0), Some(0));
    }
}
