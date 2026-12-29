//! Runs engine work, which needs Tokio, from GPUI.

use std::future::Future;

use futures::channel::mpsc;
use futures::{Stream, StreamExt as _};
use gpui_kit::{App, Global, Task};
use tokio::runtime::{Handle, Runtime};
use tokio::task::AbortHandle;

struct Tokio(Option<Runtime>);

impl Global for Tokio {}

impl Drop for Tokio {
    fn drop(&mut self) {
        // Don't hold up quitting for a request that's still waiting.
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

pub fn init(cx: &mut App) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("tomis-engine")
        .enable_all()
        .build()?;
    cx.set_global(Tokio(Some(runtime)));
    Ok(())
}

fn handle(cx: &App) -> Handle {
    let runtime = cx.global::<Tokio>().0.as_ref();
    runtime
        .expect("the runtime lives as long as the app")
        .handle()
        .clone()
}

struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs a future on Tokio. Dropping the task stops the work.
pub fn spawn<T: Send + 'static>(
    cx: &App,
    work: impl Future<Output = T> + Send + 'static,
) -> Task<T> {
    let work = handle(cx).spawn(work);
    let guard = AbortOnDrop(work.abort_handle());
    cx.background_executor().spawn(async move {
        let _guard = guard;
        match work.await {
            Ok(value) => value,
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            // Only the guard aborts it, and then nobody is waiting any more.
            Err(_) => std::future::pending().await,
        }
    })
}

/// Runs a stream on Tokio. Dropping the receiver stops the work. At most
/// `buffer` items wait for the UI, so a flood of output slows the source down
/// instead of filling memory.
pub fn stream<S>(cx: &App, buffer: usize, source: S) -> mpsc::Receiver<S::Item>
where
    S: Stream<Item: Send> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel(buffer);
    handle(cx).spawn(async move {
        let closed = sender.clone();
        let forward = source.map(Ok).forward(sender);
        tokio::select! {
            _ = forward => {}
            // Also stop while the source is silent.
            () = until_closed(closed) => {}
        }
    });
    receiver
}

async fn until_closed<T>(sender: mpsc::Sender<T>) {
    while !sender.is_closed() {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use futures::StreamExt as _;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    async fn dropping_a_task_stops_the_work(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| super::init(cx).expect("runtime"));
        let alive = Arc::new(());
        let held = alive.clone();
        let task = cx.update(|cx| {
            super::spawn(cx, async move {
                let _held = held;
                std::future::pending::<()>().await;
            })
        });
        drop(task);
        for _ in 0..200 {
            // The executor drops a cancelled task the next time it runs.
            cx.run_until_parked();
            if Arc::strong_count(&alive) == 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the work kept running");
    }

    #[gpui_kit::test]
    async fn streams_arrive_in_order_and_end(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| super::init(cx).expect("runtime"));
        let receiver = cx.update(|cx| super::stream(cx, 1, futures::stream::iter(0..50)));
        let received: Vec<_> = receiver.collect().await;
        assert_eq!(received, (0..50).collect::<Vec<_>>());
    }
}
