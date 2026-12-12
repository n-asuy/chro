//! An in-memory [`Transport`] whose connections the test drives frame by
//! frame, so feed protocols and deadlines run deterministically under paused
//! time.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use futures::channel::{mpsc, oneshot};
use futures::StreamExt as _;
use ui_core::host::{
    FeedFrame, Handle, HostError, HostFuture, HostStream, Request, Response, Transport,
};

/// The test's end of one scripted connection.
pub(super) struct Peer {
    frames: mpsc::UnboundedSender<Result<FeedFrame, HostError>>,
}

impl Peer {
    pub(super) fn text(&self, text: impl Into<String>) {
        let _ = self.frames.unbounded_send(Ok(FeedFrame::Text(text.into())));
    }

    pub(super) fn json(&self, value: serde_json::Value) {
        self.text(value.to_string());
    }

    pub(super) fn fail(&self, error: HostError) {
        let _ = self.frames.unbounded_send(Err(error));
    }

    /// End the stream the way a normal close does.
    pub(super) fn close(self) {}

    /// The client has dropped this connection.
    pub(super) fn is_closed(&self) -> bool {
        self.frames.is_closed()
    }
}

enum Script {
    Open(mpsc::UnboundedReceiver<Result<FeedFrame, HostError>>),
    Refuse(HostError),
}

#[derive(Default)]
pub(super) struct ScriptedTransport {
    scripts: RefCell<VecDeque<Script>>,
    pub(super) opened: RefCell<Vec<String>>,
    pub(super) sent: RefCell<Vec<(Handle, FeedFrame)>>,
    pub(super) requests: RefCell<Vec<Request>>,
    pub(super) reply: RefCell<Option<Response>>,
    /// Requests wait for [`ScriptedTransport::answer`], in order.
    pub(super) hold: Cell<bool>,
    held: RefCell<VecDeque<oneshot::Sender<Response>>>,
}

impl ScriptedTransport {
    pub(super) fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    /// Queue a connection that opens; frames arrive as the peer sends them.
    pub(super) fn accept(&self) -> Peer {
        let (frames, receiver) = mpsc::unbounded();
        self.scripts.borrow_mut().push_back(Script::Open(receiver));
        Peer { frames }
    }

    /// Queue a connection attempt that fails.
    pub(super) fn refuse(&self, error: HostError) {
        self.scripts.borrow_mut().push_back(Script::Refuse(error));
    }

    /// Answer the oldest held request.
    pub(super) fn answer(&self, response: Response) {
        let held = self.held.borrow_mut().pop_front().expect("a held request");
        let _ = held.send(response);
    }

    pub(super) fn opened_count(&self) -> usize {
        self.opened.borrow().len()
    }

    fn open(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        self.opened.borrow_mut().push(path_and_query);
        let script = self.scripts.borrow_mut().pop_front();
        Box::pin(async move {
            match script {
                Some(Script::Open(receiver)) => {
                    Ok(Box::pin(receiver.map(|item| item)) as HostStream<FeedFrame>)
                }
                Some(Script::Refuse(error)) => Err(error),
                // Unscripted attempts hang, as an unreachable host would.
                None => std::future::pending().await,
            }
        })
    }
}

impl Transport for ScriptedTransport {
    /// Requests never answer: deadline tests observe the caller giving up.
    fn request(&self, request: Request) -> HostFuture<Response> {
        self.requests.borrow_mut().push(request);
        if self.hold.get() {
            let (answer, answered) = oneshot::channel();
            self.held.borrow_mut().push_back(answer);
            return Box::pin(async move {
                answered
                    .await
                    .map_err(|_| HostError::Io("the test dropped the request".into()))
            });
        }
        match self.reply.borrow().clone() {
            Some(response) => Box::pin(async move { Ok(response) }),
            None => Box::pin(std::future::pending()),
        }
    }

    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        self.open(path_and_query)
    }

    fn send(&self, subscription: Handle, frame: FeedFrame) -> HostFuture<()> {
        self.sent.borrow_mut().push((subscription, frame));
        Box::pin(async { Ok(()) })
    }

    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        let handle = Handle(self.opened_count() as u64 + 1);
        let stream = self.open(path_and_query);
        Box::pin(async move { Ok((handle, stream.await?)) })
    }

    fn asset(&self, path_and_query: String) -> HostFuture<Response> {
        self.request(Request {
            method: ui_core::host::Method::Get,
            path_and_query,
            content_type: None,
            body: Vec::new(),
        })
    }

    fn submit_feedback(&self, _payload: serde_json::Value) -> HostFuture<Response> {
        Box::pin(async { Err(HostError::Unsupported) })
    }
}
