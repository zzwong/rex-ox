use std::{
    io::{self, IoSlice},
    pin::Pin,
    task::{Context, Poll},
};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const BURST_READ: usize = 128 * 1024;
const DIRECT_READS_BEFORE_BURST: u8 = 2;

/// Read ahead during bursts without leaving a large scratch buffer on each pane.
pub(super) struct TerminalRead<S> {
    inner: S,
    ahead: Vec<u8>,
    consumed: usize,
    ready_reads: u8,
}

impl<S> TerminalRead<S> {
    pub(super) fn new(inner: S) -> Self {
        Self { inner, ahead: Vec::new(), consumed: 0, ready_reads: 0 }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TerminalRead<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let this = &mut *self;
        if this.consumed == this.ahead.len() {
            this.ahead.clear();
            this.consumed = 0;
            let mut inner = Pin::new(&mut this.inner);
            // A single ready read may be an isolated frame. Check for more data
            // with another direct read before reserving burst space.
            if this.ready_reads < DIRECT_READS_BEFORE_BURST || out.remaining() >= BURST_READ {
                let previous = out.filled().len();
                let result = inner.poll_read(cx, out);
                if matches!(result, Poll::Ready(Ok(()))) && out.filled().len() != previous {
                    this.ready_reads = (this.ready_reads + 1).min(DIRECT_READS_BEFORE_BURST);
                } else {
                    this.ready_reads = 0;
                    this.ahead = Vec::new();
                }
                return result;
            }
            this.ahead.reserve_exact(BURST_READ);
            let mut ahead = ReadBuf::uninit(&mut this.ahead.spare_capacity_mut()[..BURST_READ]);
            let n = match inner.as_mut().poll_read(cx, &mut ahead) {
                Poll::Ready(Ok(())) if !ahead.filled().is_empty() => ahead.filled().len(),
                idle => {
                    // Once all buffered bytes have been delivered, keep no reservation on an idle pane.
                    this.ready_reads = 0;
                    this.ahead = Vec::new();
                    return idle;
                }
            };
            // SAFETY: ReadBuf's filled prefix is initialized; the rest of the allocation remains spare.
            unsafe { this.ahead.set_len(n) };
        }
        let end = this.ahead.len().min(this.consumed + out.remaining());
        out.put_slice(&this.ahead[this.consumed..end]);
        this.consumed = end;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TerminalRead<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, src: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, src)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        src: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, src)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, task::Waker};

    struct Input {
        data: VecDeque<u8>,
        requests: Vec<usize>,
    }

    impl AsyncRead for Input {
        fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            let n = out.remaining();
            self.requests.push(n);
            if self.data.is_empty() {
                return Poll::Pending;
            }
            for _ in 0..n.min(self.data.len()) {
                out.put_slice(&[self.data.pop_front().unwrap()]);
            }
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn isolated_small_frames_never_reserve_read_ahead() {
        let input = Input { data: VecDeque::new(), requests: Vec::new() };
        let mut stream = TerminalRead::new(input);
        let mut cx = Context::from_waker(Waker::noop());
        for i in 0..1024u16 {
            // One unmasked binary frame is available per wakeup.
            let [hi, lo] = i.to_be_bytes();
            let frame = [0x82, 2, hi, lo];
            stream.inner.data.extend(frame);
            let mut buf = [0; 4096];
            let mut read = ReadBuf::new(&mut buf);
            assert!(matches!(Pin::new(&mut stream).poll_read(&mut cx, &mut read), Poll::Ready(Ok(()))));
            assert_eq!(read.filled(), frame);
            read.clear();
            assert!(Pin::new(&mut stream).poll_read(&mut cx, &mut read).is_pending());
            // A burst-sized request would reveal even a reservation freed before returning Pending.
            assert_eq!(stream.inner.requests, [4096, 4096]);
            assert_eq!(stream.ahead.capacity(), 0);
            stream.inner.requests.clear();
        }
    }

    #[test]
    fn grows_only_for_a_burst_then_drains_and_releases() {
        let bytes: Vec<u8> = (0..=255).cycle().take(2 * BURST_READ + 11).collect();
        let input = Input { data: bytes.iter().copied().collect(), requests: Vec::new() };
        let mut stream = TerminalRead::new(input);
        let mut cx = Context::from_waker(Waker::noop());
        let mut output = Vec::new();
        loop {
            let mut buf = [0; 4096];
            let mut read = ReadBuf::new(&mut buf);
            match Pin::new(&mut stream).poll_read(&mut cx, &mut read) {
                Poll::Pending => break,
                Poll::Ready(result) => result.unwrap(),
            }
            output.extend_from_slice(read.filled());
        }
        assert_eq!(output, bytes);
        assert_eq!(stream.inner.requests, [4096, 4096, BURST_READ, BURST_READ, BURST_READ]);
        assert_eq!(stream.ahead.capacity(), 0);
        stream.inner.data.push_back(93);
        let mut buf = [0; 4096];
        let mut read = ReadBuf::new(&mut buf);
        assert!(matches!(Pin::new(&mut stream).poll_read(&mut cx, &mut read), Poll::Ready(Ok(()))));
        assert_eq!(read.filled(), [93]);
        assert_eq!(stream.inner.requests.last(), Some(&4096));
        assert_eq!(stream.ahead.capacity(), 0);
    }
}
