//! Images a reply links on the web, fetched over the system's URL session as
//! the SwiftUI app's `WebImage.fetch` does.

/// The status and body of a GET; an error when the network could not be reached.
pub fn get(
    url: &str,
) -> impl std::future::Future<Output = Result<(u16, Vec<u8>), String>> + 'static {
    platform::get(url)
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
mod platform {
    use block2::RcBlock;
    use futures::channel::oneshot;
    use objc2_foundation::{
        NSData, NSError, NSHTTPURLResponse, NSString, NSURLRequest, NSURLResponse, NSURLSession,
        NSURL,
    };
    use std::sync::Mutex;

    type Reply = Result<(u16, Vec<u8>), String>;

    pub fn get(url: &str) -> impl std::future::Future<Output = Reply> + 'static {
        let (reply, answer) = oneshot::channel::<Reply>();
        let started = start(url, reply);
        async move {
            started?;
            answer
                .await
                .unwrap_or_else(|_| Err("the request was dropped".into()))
        }
    }

    fn start(url: &str, reply: oneshot::Sender<Reply>) -> Result<(), String> {
        let url = NSURL::URLWithString(&NSString::from_str(url))
            .ok_or_else(|| format!("not a URL: {url}"))?;
        let request = NSURLRequest::requestWithURL(&url);
        let reply = Mutex::new(Some(reply));
        let handler = RcBlock::new(
            move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
                // SAFETY: the session hands valid (or null) objects for the block's duration.
                let (data, response, error) =
                    unsafe { (data.as_ref(), response.as_ref(), error.as_ref()) };
                let result = match (error, response) {
                    (Some(error), _) => Err(error.localizedDescription().to_string()),
                    (None, Some(response)) => {
                        let status = response
                            .downcast_ref::<NSHTTPURLResponse>()
                            .map_or(0, |http| http.statusCode() as u16);
                        Ok((status, data.map(NSData::to_vec).unwrap_or_default()))
                    }
                    (None, None) => Err("no response".into()),
                };
                if let Some(reply) = reply.lock().ok().and_then(|mut r| r.take()) {
                    let _ = reply.send(result);
                }
            },
        );
        let session = NSURLSession::sharedSession();
        // SAFETY: the block only moves `Send` data and is called once, on the session's queue.
        let task = unsafe { session.dataTaskWithRequest_completionHandler(&request, &handler) };
        task.resume();
        Ok(())
    }
}

#[cfg(not(any(target_os = "ios", target_os = "macos")))]
mod platform {
    pub fn get(
        _url: &str,
    ) -> impl std::future::Future<Output = Result<(u16, Vec<u8>), String>> + 'static {
        async { Err("web images load on iOS and macOS only".to_owned()) }
    }
}
