//! State for the desktop pairing pane. All timestamps are wall-clock milliseconds.
use backend_protocol::{
    MobileAddressPreference, MobileAdvertisedAddress, MobileDevice, PairingOfferRequest,
    PairingOfferResponse,
};

/// Future unsigned server timestamps stay safely beyond our signed wall clock.
pub fn timestamp_ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub const OFFER_REFRESH_LEAD_MS: i64 = 60_000;
pub const DEVICE_POLL_MS: i64 = 3_000;

#[derive(Clone, Debug)]
pub enum MobileAction {
    Interfaces,
    Devices {
        quiet: bool,
    },
    SaveAddress {
        preference: MobileAddressPreference,
        detected: Option<String>,
    },
    Offer {
        request: PairingOfferRequest,
        renewing: Option<String>,
    },
    Revoke(MobileDevice),
}

#[derive(Clone, Debug)]
pub struct MobileRequest {
    pub generation: u64,
    pub action: MobileAction,
}

#[derive(Clone, Debug)]
pub enum MobileValue {
    Interfaces(Vec<MobileAdvertisedAddress>, MobileAddressPreference),
    Devices(Vec<MobileDevice>),
    Address(MobileAddressPreference),
    Offer(PairingOfferResponse),
    Revoked,
}

#[derive(Clone, Debug)]
pub struct MobileResult {
    pub request: MobileRequest,
    pub result: Result<MobileValue, String>,
}

pub fn default_address(addresses: &[MobileAdvertisedAddress]) -> Option<String> {
    ["tailnet", "lan"].into_iter().find_map(|kind| {
        addresses
            .iter()
            .find(|entry| entry.kind == kind)
            .map(|entry| entry.address.clone())
    })
}

#[derive(Default)]
pub struct MobilePairingState {
    pub loaded: bool,
    pub interfaces_loading: bool,
    pub interfaces_error: Option<String>,
    pub addresses: Vec<MobileAdvertisedAddress>,
    pub preference: MobileAddressPreference,
    pub detected: Option<String>,
    pub address_saving: bool,
    pub address_error: Option<String>,
    pub offer: Option<PairingOfferResponse>,
    pub offer_generation: u64,
    pub generating: bool,
    pub offer_error: Option<String>,
    pub rotate_next: bool,
    pub no_auto_renew: Option<String>,
    pub devices: Vec<MobileDevice>,
    pub devices_loaded: bool,
    pub devices_generation: u64,
    pub devices_loading: bool,
    pub devices_error: Option<String>,
    pub scan_baseline: Option<usize>,
    pub pending_revoke: Option<MobileDevice>,
    pub revoking: bool,
    pub revoke_error: Option<String>,
    pub revoke_error_name: Option<String>,
    pub next_device_poll: i64,
    pub copied_until: i64,
}

impl MobilePairingState {
    pub fn selected_address(&self) -> Option<&str> {
        self.preference
            .selected_custom_address
            .as_deref()
            .or(self.detected.as_deref())
    }

    pub fn drop_offer(&mut self) {
        self.offer_generation = self.offer_generation.wrapping_add(1);
        self.offer = None;
        self.generating = false;
        self.offer_error = None;
        self.rotate_next = true;
        self.no_auto_renew = None;
        self.scan_baseline = None;
        self.copied_until = 0;
    }

    pub fn expired(&self, now: i64) -> bool {
        self.offer
            .as_ref()
            .is_some_and(|offer| now >= timestamp_ms(offer.expires_at))
    }

    pub fn should_renew(&self, now: i64, visible: bool) -> bool {
        visible
            && !self.generating
            && self.offer.as_ref().is_some_and(|offer| {
                now >= timestamp_ms(offer.expires_at) - OFFER_REFRESH_LEAD_MS
                    && self.no_auto_renew.as_deref() != Some(&offer.pairing_url)
            })
    }

    pub fn waiting_for_scan(&self, now: i64) -> bool {
        self.offer.is_some()
            && !self.expired(now)
            && self
                .scan_baseline
                .is_some_and(|count| self.devices.len() <= count)
    }

    pub fn begin_offer(&mut self, renewing: bool) -> Option<MobileRequest> {
        let address = self.selected_address()?.to_owned();
        if self.generating {
            return None;
        }
        self.offer_generation = self.offer_generation.wrapping_add(1);
        self.generating = true;
        self.offer_error = None;
        Some(MobileRequest {
            generation: self.offer_generation,
            action: MobileAction::Offer {
                request: PairingOfferRequest {
                    address: Some(address),
                    rotate: !renewing && (self.rotate_next || self.offer.is_some()),
                },
                renewing: renewing
                    .then(|| self.offer.as_ref().map(|offer| offer.pairing_url.clone()))
                    .flatten(),
            },
        })
    }

    pub fn apply(&mut self, response: MobileResult, now: i64) -> bool {
        let MobileResult { request, result } = response;
        if matches!(request.action, MobileAction::Offer { .. })
            && request.generation != self.offer_generation
        {
            return false;
        }
        if matches!(request.action, MobileAction::Devices { .. })
            && request.generation != self.devices_generation
        {
            return false;
        }
        match (request.action, result) {
            (MobileAction::Interfaces, Ok(MobileValue::Interfaces(addresses, preference))) => {
                let previous = self.selected_address().map(str::to_owned);
                if !self
                    .detected
                    .as_ref()
                    .is_some_and(|old| addresses.iter().any(|entry| &entry.address == old))
                {
                    self.detected = default_address(&addresses);
                }
                self.addresses = addresses;
                self.preference = preference;
                if self.loaded && previous.as_deref() != self.selected_address() {
                    self.drop_offer();
                }
                self.loaded = true;
                self.interfaces_loading = false;
                self.interfaces_error = None;
            }
            (MobileAction::Interfaces, Err(error)) => {
                self.interfaces_loading = false;
                self.interfaces_error = Some(error);
            }
            (MobileAction::Devices { quiet }, result) => {
                self.devices_loading = false;
                match result {
                    Ok(MobileValue::Devices(devices)) => {
                        self.devices = devices;
                        self.devices_loaded = true;
                        self.devices_error = None;
                        if self.offer.is_some() && self.scan_baseline.is_none() {
                            self.scan_baseline = Some(self.devices.len());
                        }
                    }
                    Err(error) if !quiet => self.devices_error = Some(error),
                    _ => {}
                }
            }
            (MobileAction::SaveAddress { detected, .. }, Ok(MobileValue::Address(preference))) => {
                let previous = self.selected_address().map(str::to_owned);
                self.preference = preference;
                self.detected = detected;
                if previous.as_deref() != self.selected_address() {
                    self.drop_offer();
                }
                self.address_saving = false;
                self.address_error = None;
            }
            (MobileAction::SaveAddress { .. }, Err(error)) => {
                self.address_saving = false;
                self.address_error = Some(error);
            }
            (MobileAction::Offer { .. }, Ok(MobileValue::Offer(offer))) => {
                self.no_auto_renew = (timestamp_ms(offer.expires_at) - now
                    <= OFFER_REFRESH_LEAD_MS)
                    .then(|| offer.pairing_url.clone());
                self.offer = Some(offer);
                self.generating = false;
                self.rotate_next = false;
                self.copied_until = 0;
                self.scan_baseline = self.devices_loaded.then_some(self.devices.len());
                self.next_device_poll = now + DEVICE_POLL_MS;
            }
            (MobileAction::Offer { renewing, .. }, Err(error)) => {
                self.generating = false;
                self.offer_error = Some(error);
                if let Some(url) = renewing {
                    self.no_auto_renew = Some(url);
                }
            }
            (MobileAction::Revoke(device), Ok(MobileValue::Revoked)) => {
                self.devices.retain(|entry| entry.id != device.id);
                self.pending_revoke = None;
                self.revoking = false;
                self.revoke_error = None;
            }
            (MobileAction::Revoke(device), Err(error)) => {
                self.revoking = false;
                self.pending_revoke = None;
                self.revoke_error_name = Some(device.name.clone());
                self.revoke_error = Some(format!("{}: {error}", device.name));
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn address(kind: &str, address: &str) -> MobileAdvertisedAddress {
        MobileAdvertisedAddress {
            address: address.into(),
            kind: kind.into(),
            label: kind.into(),
        }
    }
    fn offer(expires_at: i64) -> PairingOfferResponse {
        PairingOfferResponse {
            pairing_url: "chro://pair?code=a".into(),
            qr_svg: String::new(),
            endpoint: "ws://host:6768".into(),
            expires_at: expires_at.try_into().unwrap(),
        }
    }
    fn state() -> MobilePairingState {
        MobilePairingState {
            detected: Some("host".into()),
            ..Default::default()
        }
    }

    #[test]
    fn default_prefers_tailnet_then_lan_and_never_unknown() {
        assert_eq!(
            default_address(&[address("lan", "lan"), address("tailnet", "tail")]).as_deref(),
            Some("tail")
        );
        assert_eq!(
            default_address(&[address("lan", "first"), address("lan", "second")]).as_deref(),
            Some("first")
        );
        assert_eq!(default_address(&[]), None);
        assert_eq!(default_address(&[address("future", "host")]), None);
    }
    #[test]
    fn initial_interface_load_restores_custom_selection_without_rotating_first_code() {
        let mut state = MobilePairingState::default();
        let preference = MobileAddressPreference {
            custom_addresses: vec!["mac.ts.net".into()],
            selected_custom_address: Some("mac.ts.net".into()),
        };
        state.apply(
            MobileResult {
                request: MobileRequest {
                    generation: 0,
                    action: MobileAction::Interfaces,
                },
                result: Ok(MobileValue::Interfaces(
                    vec![address("lan", "lan"), address("tailnet", "tail")],
                    preference,
                )),
            },
            0,
        );
        assert_eq!(state.selected_address(), Some("mac.ts.net"));
        assert_eq!(state.detected.as_deref(), Some("tail"));
        assert!(
            matches!(state.begin_offer(false).unwrap().action, MobileAction::Offer { request: PairingOfferRequest { address: Some(address), rotate: false }, .. } if address == "mac.ts.net")
        );
    }

    #[test]
    fn custom_selection_wins_and_rejected_save_keeps_offer_and_selection() {
        let mut state = state();
        state.offer = Some(offer(600_000));
        let request = MobileRequest {
            generation: 0,
            action: MobileAction::SaveAddress {
                preference: MobileAddressPreference::default(),
                detected: None,
            },
        };
        state.apply(
            MobileResult {
                request,
                result: Err("contains a space".into()),
            },
            0,
        );
        assert_eq!(state.selected_address(), Some("host"));
        assert!(state.offer.is_some());
        state.preference.selected_custom_address = Some("mac.ts.net".into());
        assert_eq!(state.selected_address(), Some("mac.ts.net"));
    }
    #[test]
    fn switching_address_drops_code_ignores_stale_response_and_rotates_next() {
        let mut state = state();
        let old = state.begin_offer(false).unwrap();
        state.drop_offer();
        assert!(!state.apply(
            MobileResult {
                request: old,
                result: Ok(MobileValue::Offer(offer(600_000)))
            },
            0
        ));
        assert!(state.offer.is_none());
        let request = state.begin_offer(false).unwrap();
        assert!(matches!(
            request.action,
            MobileAction::Offer {
                request: PairingOfferRequest { rotate: true, .. },
                ..
            }
        ));
    }
    #[test]
    fn initial_offer_does_not_rotate_but_manual_regeneration_does() {
        let mut state = state();
        let request = state.begin_offer(false).unwrap();
        assert!(matches!(
            &request.action,
            MobileAction::Offer {
                request: PairingOfferRequest { rotate: false, .. },
                ..
            }
        ));
        state.apply(
            MobileResult {
                request,
                result: Ok(MobileValue::Offer(offer(600_000))),
            },
            0,
        );
        assert!(matches!(
            state.begin_offer(false).unwrap().action,
            MobileAction::Offer {
                request: PairingOfferRequest { rotate: true, .. },
                ..
            }
        ));
    }
    #[test]
    fn renewal_uses_wall_clock_visibility_and_failure_or_short_offer_prevents_loop() {
        let mut state = state();
        let request = state.begin_offer(false).unwrap();
        state.apply(
            MobileResult {
                request,
                result: Ok(MobileValue::Offer(offer(600_000))),
            },
            0,
        );
        assert!(!state.should_renew(539_999, true));
        assert!(!state.should_renew(700_000, false));
        assert!(state.should_renew(540_000, true));
        let request = state.begin_offer(true).unwrap();
        assert!(matches!(
            &request.action,
            MobileAction::Offer {
                request: PairingOfferRequest { rotate: false, .. },
                ..
            }
        ));
        state.apply(
            MobileResult {
                request,
                result: Err("listener stopped".into()),
            },
            540_000,
        );
        assert!(!state.should_renew(700_000, true));
        assert!(state.expired(600_000));
        assert!(state.offer.is_some());
        let request = state.begin_offer(false).unwrap();
        state.apply(
            MobileResult {
                request,
                result: Ok(MobileValue::Offer(offer(720_000))),
            },
            700_000,
        );
        assert!(!state.should_renew(730_000, true));
    }
    #[test]
    fn quiet_poll_preserves_list_and_new_device_stops_polling() {
        let mut state = state();
        state.offer = Some(offer(600_000));
        state.scan_baseline = Some(0);
        assert!(state.waiting_for_scan(0));
        let request = MobileRequest {
            generation: 0,
            action: MobileAction::Devices { quiet: true },
        };
        state.apply(
            MobileResult {
                request: request.clone(),
                result: Err("offline".into()),
            },
            0,
        );
        assert!(state.devices_error.is_none());
        state.apply(
            MobileResult {
                request,
                result: Ok(MobileValue::Devices(vec![MobileDevice {
                    id: uuid::Uuid::from_u128(1),
                    name: "Phone".into(),
                    paired_at: 1,
                    last_seen_at: None,
                }])),
            },
            0,
        );
        assert!(!state.waiting_for_scan(0));
    }
    #[test]
    fn stale_device_poll_cannot_restore_a_revoked_device() {
        let mut state = state();
        state.devices_generation = 2;
        let request = MobileRequest {
            generation: 1,
            action: MobileAction::Devices { quiet: true },
        };
        let device = MobileDevice {
            id: uuid::Uuid::from_u128(2),
            name: "Phone".into(),
            paired_at: 1,
            last_seen_at: None,
        };
        assert!(!state.apply(
            MobileResult {
                request,
                result: Ok(MobileValue::Devices(vec![device]))
            },
            0
        ));
        assert!(state.devices.is_empty());
    }

    #[test]
    fn revoke_failure_keeps_device_and_success_removes_only_target() {
        let mut state = state();
        let device = MobileDevice {
            id: uuid::Uuid::from_u128(1),
            name: "Phone".into(),
            paired_at: 1,
            last_seen_at: None,
        };
        state.devices = vec![device.clone()];
        state.pending_revoke = Some(device.clone());
        let request = MobileRequest {
            generation: 0,
            action: MobileAction::Revoke(device),
        };
        state.apply(
            MobileResult {
                request: request.clone(),
                result: Err("disk full".into()),
            },
            0,
        );
        assert_eq!(state.devices.len(), 1);
        assert!(state.revoke_error.as_deref().unwrap().contains("disk full"));
        state.apply(
            MobileResult {
                request,
                result: Ok(MobileValue::Revoked),
            },
            0,
        );
        assert!(state.devices.is_empty());
        assert!(state.pending_revoke.is_none());
    }
}
