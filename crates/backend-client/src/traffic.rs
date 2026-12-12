//! Per-route backend traffic. Every feed the client opens connects through
//! [`connect_async`] and every HTTP response the transport reads is passed to
//! [`record_response`], so the process can tell which routes hold
//! connections and which ones move the bytes it has to decode.

use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock, Mutex,
    },
    task::{Context, Poll},
};

use futures::{Sink, Stream};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, handshake::client::Response, Error, Message},
    MaybeTlsStream, WebSocketStream,
};
use ui_core::host::traffic::RouteTraffic;

/// A metered client socket to the backend.
pub(crate) type Socket = Metered<WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>>;

#[derive(Default)]
struct Counters {
    open: AtomicU64,
    opened: AtomicU64,
    messages: AtomicU64,
    bytes: AtomicU64,
}

static ROUTES: LazyLock<Mutex<BTreeMap<String, Arc<Counters>>>> = LazyLock::new(Default::default);

/// The route a request path belongs to: the query is dropped and every UUID
/// segment becomes `:id`, so one route collects all of its subscriptions.
pub fn route(path: &str) -> String {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    path.split('/')
        .map(|segment| {
            if uuid::Uuid::try_parse(segment).is_ok() {
                ":id"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn counters(route: &str) -> Arc<Counters> {
    ROUTES
        .lock()
        .unwrap()
        .entry(route.to_owned())
        .or_default()
        .clone()
}

/// Counts one HTTP response of `body_bytes` under the route of
/// `path_and_query`: `opened` and `messages` count requests, `open` stays 0.
pub(crate) fn record_response(path_and_query: &str, body_bytes: usize) {
    let counters = counters(&route(path_and_query));
    counters.opened.fetch_add(1, Ordering::Relaxed);
    counters.messages.fetch_add(1, Ordering::Relaxed);
    counters
        .bytes
        .fetch_add(body_bytes as u64, Ordering::Relaxed);
}

/// Every route's traffic so far.
pub fn snapshot() -> BTreeMap<String, RouteTraffic> {
    ROUTES
        .lock()
        .unwrap()
        .iter()
        .map(|(route, counters)| {
            (
                route.clone(),
                RouteTraffic {
                    open: counters.open.load(Ordering::Relaxed),
                    opened: counters.opened.load(Ordering::Relaxed),
                    messages: counters.messages.load(Ordering::Relaxed),
                    bytes: counters.bytes.load(Ordering::Relaxed),
                },
            )
        })
        .collect()
}

/// Opens a WebSocket like [`tokio_tungstenite::connect_async`] and meters
/// what it receives under the request's route. The error is boxed: callers
/// only report it, and the unboxed one is large.
pub(crate) async fn connect_async(
    request: impl IntoClientRequest + Unpin,
) -> Result<(Socket, Response), Box<Error>> {
    let request = request.into_client_request()?;
    let route = route(request.uri().path());
    let (socket, response) = tokio_tungstenite::connect_async(request).await?;
    Ok((Metered::new(&route, socket), response))
}

/// A socket counted under one route while it lives.
pub(crate) struct Metered<S> {
    inner: S,
    counters: Arc<Counters>,
}

impl<S> Metered<S> {
    fn new(route: &str, inner: S) -> Self {
        let counters = counters(route);
        counters.open.fetch_add(1, Ordering::Relaxed);
        counters.opened.fetch_add(1, Ordering::Relaxed);
        Self { inner, counters }
    }
}

impl<S> Drop for Metered<S> {
    fn drop(&mut self) {
        self.counters.open.fetch_sub(1, Ordering::Relaxed);
    }
}

impl<S, E> Stream for Metered<S>
where
    S: Stream<Item = Result<Message, E>> + Unpin,
{
    type Item = Result<Message, E>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let next = Pin::new(&mut self.inner).poll_next(cx);
        if let Poll::Ready(Some(Ok(message @ (Message::Text(_) | Message::Binary(_))))) = &next {
            self.counters.messages.fetch_add(1, Ordering::Relaxed);
            self.counters
                .bytes
                .fetch_add(message.len() as u64, Ordering::Relaxed);
        }
        next
    }
}

impl<S> Sink<Message> for Metered<S>
where
    S: Sink<Message> + Unpin,
{
    type Error = S::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        Pin::new(&mut self.inner).start_send(item)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    fn messages(items: Vec<Message>) -> impl Stream<Item = Result<Message, ()>> + Unpin {
        futures::stream::iter(items.into_iter().map(Ok))
    }

    #[test]
    fn route_drops_the_query_and_names_ids() {
        assert_eq!(
            route("/streams/tasks/2f1e3c1a-9b7d-4c56-8e2f-0a1b2c3d4e5f/runs?since=4"),
            "/streams/tasks/:id/runs"
        );
        assert_eq!(
            route("/streams/task-drafts?project_id=7"),
            "/streams/task-drafts"
        );
        assert_eq!(route("/streams/tasks"), "/streams/tasks");
    }

    #[tokio::test]
    async fn counts_data_messages_and_live_connections_per_route() {
        let name = "/test/traffic/counts";
        let before = snapshot();
        let mut first = Metered::new(
            name,
            messages(vec![
                Message::Text("abcd".into()),
                Message::Ping(vec![1, 2, 3]),
                Message::Binary(vec![0; 10]),
            ]),
        );
        let second = Metered::new(name, messages(Vec::new()));
        while first.next().await.is_some() {}

        let during = ui_core::host::traffic::delta(&before, &snapshot());
        assert_eq!(
            during.get(name),
            Some(&RouteTraffic {
                open: 2,
                opened: 2,
                messages: 2,
                bytes: 14,
            })
        );

        drop(first);
        drop(second);
        assert_eq!(snapshot()[name].open, 0);
    }

    #[test]
    fn counts_http_responses_as_requests_without_open_connections() {
        let before = snapshot();
        record_response(
            "/test/traffic/http/2f1e3c1a-9b7d-4c56-8e2f-0a1b2c3d4e5f?limit=2",
            300,
        );
        record_response(
            "/test/traffic/http/0a1b2c3d-9b7d-4c56-8e2f-2f1e3c1a4e5f",
            200,
        );
        assert_eq!(
            ui_core::host::traffic::delta(&before, &snapshot()).get("/test/traffic/http/:id"),
            Some(&RouteTraffic {
                open: 0,
                opened: 2,
                messages: 2,
                bytes: 500,
            })
        );
    }
}
