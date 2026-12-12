//! What a transport reports about its traffic to the backend, per route.

use std::collections::BTreeMap;

/// What one route has done since the process started, except `open`, which
/// is the number of its feed connections alive right now. For a feed,
/// `opened` counts connections and `messages` the data frames received; for
/// an HTTP route both count requests, and `bytes` is the response bodies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct RouteTraffic {
    pub open: u64,
    pub opened: u64,
    pub messages: u64,
    pub bytes: u64,
}

/// Traffic between two snapshots: the counts made in between, with `open`
/// as it stands at `after`. Routes with nothing open and nothing done in
/// between are left out.
pub fn delta(
    before: &BTreeMap<String, RouteTraffic>,
    after: &BTreeMap<String, RouteTraffic>,
) -> BTreeMap<String, RouteTraffic> {
    after
        .iter()
        .filter_map(|(route, now)| {
            let then = before.get(route).copied().unwrap_or_default();
            let change = RouteTraffic {
                open: now.open,
                opened: now.opened.saturating_sub(then.opened),
                messages: now.messages.saturating_sub(then.messages),
                bytes: now.bytes.saturating_sub(then.bytes),
            };
            (change != RouteTraffic::default()).then(|| (route.clone(), change))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_counts_the_interval_and_leaves_out_idle_closed_routes() {
        let quiet = RouteTraffic {
            open: 0,
            opened: 3,
            messages: 9,
            bytes: 90,
        };
        let held = RouteTraffic { open: 1, ..quiet };
        let busy = RouteTraffic { open: 2, ..quiet };
        let before = BTreeMap::from([
            ("/quiet".to_owned(), quiet),
            ("/held".to_owned(), held),
            ("/busy".to_owned(), busy),
        ]);
        let mut after = before.clone();
        after.insert(
            "/busy".to_owned(),
            RouteTraffic {
                open: 2,
                opened: 4,
                messages: 12,
                bytes: 150,
            },
        );
        assert_eq!(
            delta(&before, &after),
            BTreeMap::from([
                (
                    "/busy".to_owned(),
                    RouteTraffic {
                        open: 2,
                        opened: 1,
                        messages: 3,
                        bytes: 60,
                    }
                ),
                (
                    "/held".to_owned(),
                    RouteTraffic {
                        open: 1,
                        ..RouteTraffic::default()
                    }
                ),
            ])
        );
    }
}
