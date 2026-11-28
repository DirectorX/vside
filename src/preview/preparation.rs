//! One request's read-only CPU fallback and native work, bounded to one of each.
use anyhow::Result;
use gpui_kit::BackgroundExecutor;
use std::future::Future;

pub(super) async fn parallel<C: Send + 'static, N: Send + 'static>(
    executor: &BackgroundExecutor,
    fallback: impl Future<Output = Result<C>> + Send + 'static,
    native: impl Future<Output = Result<Option<N>>> + Send + 'static,
) -> (Result<C>, Result<Option<N>>) {
    let fallback = executor.spawn(fallback);
    let native = executor.spawn(native);
    let fallback = fallback.await;
    let native = native.await;
    // A GPU result cannot rescue a failed fallback/frame validation. In
    // particular, do not seed a surface before discovering that CPU failure.
    if fallback.is_err() {
        (fallback, Ok(None))
    } else {
        (fallback, native)
    }
}

#[cfg(test)]
mod tests {
    use super::parallel;
    use gpui_kit::TestAppContext;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[gpui_kit::test]
    async fn both_workers_start_before_either_is_awaited(cx: &mut TestAppContext) {
        let (send, recv) = async_channel::bounded(1);
        let (fallback, native) = parallel(
            &cx.executor(),
            async move {
                recv.recv().await?;
                Ok(17)
            },
            async move {
                send.send(()).await?;
                Ok(Some(23))
            },
        )
        .await;
        assert_eq!(fallback.unwrap(), 17);
        assert_eq!(native.unwrap(), Some(23));
    }
    struct Token(Arc<AtomicUsize>);
    impl Drop for Token {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[gpui_kit::test]
    async fn failed_fallback_discards_completed_native_candidate(cx: &mut TestAppContext) {
        let drops = Arc::new(AtomicUsize::new(0));
        let marker = drops.clone();
        let (fallback, native) = parallel::<(), _>(
            &cx.executor(),
            async { anyhow::bail!("fallback invalid") },
            async move { Ok(Some(Token(marker))) },
        )
        .await;
        assert_eq!(fallback.unwrap_err().to_string(), "fallback invalid");
        assert!(native.unwrap().is_none());
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
    #[gpui_kit::test]
    async fn native_failure_keeps_successful_cpu_fallback(cx: &mut TestAppContext) {
        let (fallback, native) = parallel::<_, ()>(&cx.executor(), async { Ok(17) }, async {
            anyhow::bail!("GPU failed")
        })
        .await;
        assert_eq!(fallback.unwrap(), 17);
        assert_eq!(native.unwrap_err().to_string(), "GPU failed");
    }
}
