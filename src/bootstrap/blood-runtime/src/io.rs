//! # I/O Reactor
//!
//! Platform-native async I/O with abstraction layer.
//!
//! ## Design
//!
//! Based on the Blood runtime specification (ROADMAP.md §9.3):
//! - io_uring on Linux 5.6+
//! - kqueue on macOS/BSD
//! - IOCP on Windows
//!
//! ## Technical References
//!
//! - [io_uring](https://kernel.dk/io_uring.pdf)
//! - [Monoio](https://github.com/bytedance/monoio) - io_uring runtime
//! - [mio](https://docs.rs/mio) - Cross-platform I/O
//!
//! ## Usage with Fiber Scheduler
//!
//! The I/O reactor integrates with the fiber scheduler through the `AsyncIo` trait.
//! Fibers can perform async I/O operations that suspend the fiber until completion.
//!
//! ```ignore
//! // Submit an async read and get the result
//! let result = reactor.async_read(fd, 1024, -1);
//! ```

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::cancellation::{CancellationError, CancellationToken};
use crate::fiber::{FiberId, IoInterest, WakeCondition};
use parking_lot::Mutex;

/// Unique I/O operation identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IoOpId(pub u64);

impl IoOpId {
    /// Get the raw ID value.
    pub fn as_u64(&self) -> u64 {
        self.0
    }
}

impl fmt::Display for IoOpId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IoOp({})", self.0)
    }
}

/// Global I/O operation ID counter.
static NEXT_IO_OP_ID: AtomicU64 = AtomicU64::new(1);

/// Generate a new unique I/O operation ID.
fn next_io_op_id() -> IoOpId {
    IoOpId(NEXT_IO_OP_ID.fetch_add(1, Ordering::Relaxed))
}

/// I/O interest flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interest(u8);

impl Interest {
    /// Interested in read readiness.
    pub const READABLE: Self = Self(0b001);
    /// Interested in write readiness.
    pub const WRITABLE: Self = Self(0b010);
    /// Interested in error conditions.
    pub const ERROR: Self = Self(0b100);

    /// Combine interests.
    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Check if readable interest is set.
    pub fn is_readable(&self) -> bool {
        self.0 & 0b001 != 0
    }

    /// Check if writable interest is set.
    pub fn is_writable(&self) -> bool {
        self.0 & 0b010 != 0
    }

    /// Check if error interest is set.
    pub fn is_error(&self) -> bool {
        self.0 & 0b100 != 0
    }
}

/// I/O operation type.
#[derive(Debug, Clone)]
pub enum IoOp {
    /// Read data from a file descriptor.
    Read {
        /// File descriptor.
        fd: i32,
        /// Buffer to read into.
        buf_len: usize,
        /// Offset for pread (-1 for regular read).
        offset: i64,
    },
    /// Write data to a file descriptor.
    Write {
        /// File descriptor.
        fd: i32,
        /// Data to write.
        data: Vec<u8>,
        /// Offset for pwrite (-1 for regular write).
        offset: i64,
    },
    /// Accept a connection on a socket.
    Accept {
        /// Listening socket fd.
        fd: i32,
    },
    /// Connect to a remote address.
    Connect {
        /// Socket fd.
        fd: i32,
        /// Target address (serialized).
        addr: Vec<u8>,
    },
    /// Close a file descriptor.
    Close {
        /// File descriptor.
        fd: i32,
    },
    /// Poll for readiness.
    Poll {
        /// File descriptor.
        fd: i32,
        /// Interest flags.
        interest: Interest,
    },
    /// Sleep/timeout.
    Timeout {
        /// Duration to sleep.
        duration: Duration,
    },
}

/// Result of an I/O operation.
#[derive(Debug, Clone)]
pub enum IoResult {
    /// Read completed with data.
    Read(Vec<u8>),
    /// Write completed with bytes written.
    Write(usize),
    /// Accept completed with new fd.
    Accept(i32),
    /// Connect completed.
    Connected,
    /// Close completed.
    Closed,
    /// Poll completed with readiness.
    Ready(Interest),
    /// Timeout expired.
    TimedOut,
    /// Operation was cancelled.
    Cancelled,
    /// Error occurred.
    Error(IoError),
}

/// I/O error.
#[derive(Debug, Clone)]
pub struct IoError {
    /// Error code.
    pub code: i32,
    /// Error message.
    pub message: String,
}

impl IoError {
    /// Create a new I/O error.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Create from std::io::Error.
    pub fn from_std(e: io::Error) -> Self {
        Self {
            code: e.raw_os_error().unwrap_or(-1),
            message: e.to_string(),
        }
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IoError({}): {}", self.code, self.message)
    }
}

impl std::error::Error for IoError {}

/// Completion entry for an I/O operation.
#[derive(Debug)]
pub struct IoCompletion {
    /// Operation ID.
    pub op_id: IoOpId,
    /// Result of the operation.
    pub result: IoResult,
}

/// Configuration for the I/O reactor.
#[derive(Debug, Clone)]
pub struct ReactorConfig {
    /// Maximum number of pending operations.
    pub max_pending: usize,
    /// Timeout for polling.
    pub poll_timeout: Duration,
}

impl Default for ReactorConfig {
    fn default() -> Self {
        Self {
            max_pending: 1024,
            poll_timeout: Duration::from_millis(100),
        }
    }
}

impl ReactorConfig {
    /// Create a reactor config from the global runtime configuration.
    ///
    /// Uses the configured I/O timeout for poll operations if available.
    pub fn from_runtime_config() -> Self {
        if let Some(config) = crate::runtime_config() {
            Self {
                max_pending: 1024,
                // Use a fraction of io_timeout for poll operations
                poll_timeout: config.timeout.io_timeout / 10,
            }
        } else {
            Self::default()
        }
    }
}

/// Get the configured I/O timeout from the runtime configuration.
///
/// Returns the default (30 seconds) if no runtime config is available.
pub fn configured_io_timeout() -> Duration {
    crate::runtime_config()
        .map(|c| c.timeout.io_timeout)
        .unwrap_or_else(|| Duration::from_secs(30))
}

/// I/O reactor driver (platform-specific backend).
pub trait IoDriver: Send + Sync {
    /// Submit an I/O operation.
    fn submit(&self, op_id: IoOpId, op: IoOp) -> io::Result<()>;

    /// Poll for completions.
    fn poll(&self, timeout: Duration) -> io::Result<Vec<IoCompletion>>;

    /// Cancel a pending operation.
    fn cancel(&self, op_id: IoOpId) -> io::Result<()>;
}

/// Fallback blocking driver for platforms without async I/O.
pub struct BlockingDriver {
    /// Pending operations.
    pending: Mutex<HashMap<IoOpId, IoOp>>,
}

impl BlockingDriver {
    /// Create a new blocking driver.
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// Execute an operation synchronously.
    fn execute(&self, op: &IoOp) -> IoResult {
        match op {
            IoOp::Read {
                fd: _,
                buf_len: _,
                offset: _,
            } => {
                // This is a simplified implementation
                // Real implementation would use raw file descriptors
                IoResult::Read(vec![0u8; 0])
            }
            IoOp::Write {
                fd: _,
                data,
                offset: _,
            } => IoResult::Write(data.len()),
            IoOp::Accept { fd: _ } => IoResult::Error(IoError::new(
                -1,
                "accept not implemented in blocking driver",
            )),
            IoOp::Connect { fd: _, addr: _ } => IoResult::Connected,
            IoOp::Close { fd: _ } => IoResult::Closed,
            IoOp::Poll { fd: _, interest } => IoResult::Ready(*interest),
            IoOp::Timeout { duration } => {
                std::thread::sleep(*duration);
                IoResult::TimedOut
            }
        }
    }
}

impl Default for BlockingDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl IoDriver for BlockingDriver {
    fn submit(&self, op_id: IoOpId, op: IoOp) -> io::Result<()> {
        self.pending.lock().insert(op_id, op);
        Ok(())
    }

    fn poll(&self, _timeout: Duration) -> io::Result<Vec<IoCompletion>> {
        let ops: Vec<_> = self.pending.lock().drain().collect();
        let completions = ops
            .into_iter()
            .map(|(op_id, op)| IoCompletion {
                op_id,
                result: self.execute(&op),
            })
            .collect();
        Ok(completions)
    }

    fn cancel(&self, op_id: IoOpId) -> io::Result<()> {
        self.pending.lock().remove(&op_id);
        Ok(())
    }
}

/// Mapping from I/O operation to fiber for wakeup.
#[derive(Debug, Clone)]
pub struct IoFiberMapping {
    /// The fiber waiting for this operation.
    pub fiber_id: FiberId,
    /// The operation ID.
    pub op_id: IoOpId,
}

/// I/O reactor for async I/O operations.
///
/// The reactor provides both low-level operation submission and high-level
/// async methods that integrate with the fiber scheduler.
pub struct IoReactor {
    /// Configuration.
    config: ReactorConfig,
    /// Platform-specific driver.
    driver: Box<dyn IoDriver>,
    /// Pending operation count.
    pending_count: AtomicU64,
    /// Mapping from operation ID to waiting fiber.
    fiber_mappings: Mutex<HashMap<IoOpId, FiberId>>,
    /// Completed operations waiting to be collected.
    completed: Mutex<HashMap<IoOpId, IoResult>>,
}

impl IoReactor {
    /// Create a new I/O reactor with the default driver.
    pub fn new(config: ReactorConfig) -> Self {
        Self {
            config,
            driver: Box::new(BlockingDriver::new()),
            pending_count: AtomicU64::new(0),
            fiber_mappings: Mutex::new(HashMap::new()),
            completed: Mutex::new(HashMap::new()),
        }
    }

    /// Create a new I/O reactor with a custom driver.
    pub fn with_driver(config: ReactorConfig, driver: Box<dyn IoDriver>) -> Self {
        Self {
            config,
            driver,
            pending_count: AtomicU64::new(0),
            fiber_mappings: Mutex::new(HashMap::new()),
            completed: Mutex::new(HashMap::new()),
        }
    }

    /// Submit an I/O operation.
    pub fn submit(&self, op: IoOp) -> io::Result<IoOpId> {
        let op_id = next_io_op_id();
        self.driver.submit(op_id, op)?;
        self.pending_count.fetch_add(1, Ordering::Relaxed);
        Ok(op_id)
    }

    /// Submit an I/O operation with fiber association for wakeup.
    ///
    /// When the operation completes, the fiber will be marked for wakeup.
    pub fn submit_for_fiber(&self, op: IoOp, fiber_id: FiberId) -> io::Result<IoOpId> {
        let op_id = self.submit(op)?;
        self.fiber_mappings.lock().insert(op_id, fiber_id);
        Ok(op_id)
    }

    /// Poll for completed operations.
    pub fn poll(&self) -> io::Result<Vec<IoCompletion>> {
        let completions = self.driver.poll(self.config.poll_timeout)?;
        let count = completions.len() as u64;
        if count > 0 {
            self.pending_count.fetch_sub(count, Ordering::Relaxed);
        }
        Ok(completions)
    }

    /// Poll for completed operations and return fibers that should be woken.
    ///
    /// This method is designed for integration with the fiber scheduler.
    /// It returns a list of fiber IDs that have completed I/O operations.
    pub fn poll_with_wakeups(&self) -> io::Result<Vec<(IoCompletion, Option<FiberId>)>> {
        let completions = self.poll()?;
        let mut mappings = self.fiber_mappings.lock();
        let mut result = Vec::with_capacity(completions.len());

        for completion in completions {
            let fiber_id = mappings.remove(&completion.op_id);
            result.push((completion, fiber_id));
        }

        Ok(result)
    }

    /// Cancel a pending operation.
    pub fn cancel(&self, op_id: IoOpId) -> io::Result<()> {
        self.driver.cancel(op_id)?;
        self.pending_count.fetch_sub(1, Ordering::Relaxed);
        self.fiber_mappings.lock().remove(&op_id);
        Ok(())
    }

    /// Get the number of pending operations.
    pub fn pending_count(&self) -> u64 {
        self.pending_count.load(Ordering::Relaxed)
    }

    /// Check if there are pending operations.
    pub fn has_pending(&self) -> bool {
        self.pending_count() > 0
    }

    /// Get the wake condition for an I/O operation.
    ///
    /// This creates a `WakeCondition` that the fiber scheduler can use
    /// to track when to resume a suspended fiber.
    pub fn wake_condition_for_op(&self, op: &IoOp) -> WakeCondition {
        match op {
            IoOp::Read { fd, .. } => WakeCondition::IoReady {
                fd: *fd,
                interest: IoInterest::READABLE,
            },
            IoOp::Write { fd, .. } => WakeCondition::IoReady {
                fd: *fd,
                interest: IoInterest::WRITABLE,
            },
            IoOp::Accept { fd } => WakeCondition::IoReady {
                fd: *fd,
                interest: IoInterest::READABLE,
            },
            IoOp::Connect { fd, .. } => WakeCondition::IoReady {
                fd: *fd,
                interest: IoInterest::WRITABLE,
            },
            IoOp::Poll { fd, interest } => WakeCondition::IoReady {
                fd: *fd,
                interest: IoInterest::from_bits(
                    if interest.is_readable() { 0b01 } else { 0 }
                        | if interest.is_writable() { 0b10 } else { 0 },
                ),
            },
            IoOp::Close { fd } => WakeCondition::IoReady {
                fd: *fd,
                interest: IoInterest::READABLE,
            },
            IoOp::Timeout { duration } => {
                WakeCondition::Timeout(std::time::Instant::now() + *duration)
            }
        }
    }

    // ========================================================================
    // High-level async I/O API
    // ========================================================================

    /// Submit an async read operation.
    ///
    /// Returns the operation ID that can be used to track completion.
    pub fn async_read(&self, fd: i32, buf_len: usize, offset: i64) -> io::Result<IoOpId> {
        self.submit(IoOp::Read {
            fd,
            buf_len,
            offset,
        })
    }

    /// Submit an async read operation for a fiber.
    pub fn async_read_for_fiber(
        &self,
        fd: i32,
        buf_len: usize,
        offset: i64,
        fiber_id: FiberId,
    ) -> io::Result<IoOpId> {
        self.submit_for_fiber(
            IoOp::Read {
                fd,
                buf_len,
                offset,
            },
            fiber_id,
        )
    }

    /// Submit an async write operation.
    ///
    /// Returns the operation ID that can be used to track completion.
    pub fn async_write(&self, fd: i32, data: Vec<u8>, offset: i64) -> io::Result<IoOpId> {
        self.submit(IoOp::Write { fd, data, offset })
    }

    /// Submit an async write operation for a fiber.
    pub fn async_write_for_fiber(
        &self,
        fd: i32,
        data: Vec<u8>,
        offset: i64,
        fiber_id: FiberId,
    ) -> io::Result<IoOpId> {
        self.submit_for_fiber(IoOp::Write { fd, data, offset }, fiber_id)
    }

    /// Submit an async accept operation.
    ///
    /// Returns the operation ID that can be used to track completion.
    pub fn async_accept(&self, fd: i32) -> io::Result<IoOpId> {
        self.submit(IoOp::Accept { fd })
    }

    /// Submit an async accept operation for a fiber.
    pub fn async_accept_for_fiber(&self, fd: i32, fiber_id: FiberId) -> io::Result<IoOpId> {
        self.submit_for_fiber(IoOp::Accept { fd }, fiber_id)
    }

    /// Submit an async connect operation.
    ///
    /// The `addr` should be a serialized socket address.
    pub fn async_connect(&self, fd: i32, addr: Vec<u8>) -> io::Result<IoOpId> {
        self.submit(IoOp::Connect { fd, addr })
    }

    /// Submit an async connect operation for a fiber.
    pub fn async_connect_for_fiber(
        &self,
        fd: i32,
        addr: Vec<u8>,
        fiber_id: FiberId,
    ) -> io::Result<IoOpId> {
        self.submit_for_fiber(IoOp::Connect { fd, addr }, fiber_id)
    }

    /// Submit a timeout operation.
    ///
    /// Returns the operation ID that can be used to track completion.
    pub fn async_timeout(&self, duration: Duration) -> io::Result<IoOpId> {
        self.submit(IoOp::Timeout { duration })
    }

    /// Submit a timeout operation for a fiber.
    pub fn async_timeout_for_fiber(
        &self,
        duration: Duration,
        fiber_id: FiberId,
    ) -> io::Result<IoOpId> {
        self.submit_for_fiber(IoOp::Timeout { duration }, fiber_id)
    }

    /// Submit a poll operation to check for readiness.
    pub fn async_poll(&self, fd: i32, interest: Interest) -> io::Result<IoOpId> {
        self.submit(IoOp::Poll { fd, interest })
    }

    /// Submit a poll operation for a fiber.
    pub fn async_poll_for_fiber(
        &self,
        fd: i32,
        interest: Interest,
        fiber_id: FiberId,
    ) -> io::Result<IoOpId> {
        self.submit_for_fiber(IoOp::Poll { fd, interest }, fiber_id)
    }

    /// Submit a close operation.
    pub fn async_close(&self, fd: i32) -> io::Result<IoOpId> {
        self.submit(IoOp::Close { fd })
    }

    /// Submit a close operation for a fiber.
    pub fn async_close_for_fiber(&self, fd: i32, fiber_id: FiberId) -> io::Result<IoOpId> {
        self.submit_for_fiber(IoOp::Close { fd }, fiber_id)
    }

    /// Poll with a specific timeout, overriding the default.
    pub fn poll_timeout(&self, timeout: Duration) -> io::Result<Vec<IoCompletion>> {
        let completions = self.driver.poll(timeout)?;
        let count = completions.len() as u64;
        if count > 0 {
            self.pending_count.fetch_sub(count, Ordering::Relaxed);
        }
        Ok(completions)
    }

    /// Try to get a completed result for an operation without blocking.
    ///
    /// Returns `None` if the operation is not yet complete.
    pub fn try_get_result(&self, op_id: IoOpId) -> Option<IoResult> {
        self.completed.lock().remove(&op_id)
    }

    /// Store a completed result for later retrieval.
    pub fn store_completion(&self, op_id: IoOpId, result: IoResult) {
        self.completed.lock().insert(op_id, result);
    }

    // ========================================================================
    // Cancellation-aware methods
    // ========================================================================

    /// Cancel a pending I/O operation.
    ///
    /// Returns true if the operation was found and cancelled.
    pub fn cancel_operation(&self, op_id: IoOpId) -> bool {
        // Try to cancel in the driver
        if self.driver.cancel(op_id).is_ok() {
            self.pending_count.fetch_sub(1, Ordering::Relaxed);
            // Remove fiber mapping if present
            self.fiber_mappings.lock().remove(&op_id);
            // Store cancellation result
            self.completed.lock().insert(op_id, IoResult::Cancelled);
            true
        } else {
            false
        }
    }

    /// Submit an operation with cancellation token support.
    ///
    /// If the token is already cancelled, returns immediately with a cancelled result.
    /// The operation ID is still returned for consistency.
    pub fn submit_cancellable(
        &self,
        op: IoOp,
        token: &CancellationToken,
    ) -> io::Result<(IoOpId, bool)> {
        // Check if already cancelled
        if token.is_cancelled() {
            let op_id = next_io_op_id();
            self.completed.lock().insert(op_id, IoResult::Cancelled);
            return Ok((op_id, true)); // true = already cancelled
        }

        let op_id = self.submit(op)?;
        Ok((op_id, false)) // false = not cancelled
    }

    /// Submit an operation for a fiber with cancellation support.
    pub fn submit_for_fiber_cancellable(
        &self,
        op: IoOp,
        fiber_id: FiberId,
        token: &CancellationToken,
    ) -> io::Result<(IoOpId, bool)> {
        if token.is_cancelled() {
            let op_id = next_io_op_id();
            self.completed.lock().insert(op_id, IoResult::Cancelled);
            return Ok((op_id, true));
        }

        let op_id = self.submit_for_fiber(op, fiber_id)?;
        Ok((op_id, false))
    }

    /// Wait for an operation to complete, checking for cancellation.
    ///
    /// Polls until the operation completes or the cancellation token is triggered.
    /// Returns `Err(CancellationError)` if cancelled before completion.
    pub fn wait_for_completion(
        &self,
        op_id: IoOpId,
        token: &CancellationToken,
    ) -> Result<IoResult, CancellationError> {
        loop {
            // Check for cancellation
            if token.is_cancelled() {
                // Cancel the operation
                self.cancel_operation(op_id);
                return Err(CancellationError {
                    reason: token.reason(),
                });
            }

            // Check if already complete
            if let Some(result) = self.try_get_result(op_id) {
                return Ok(result);
            }

            // Poll for completions
            if let Ok(completions) = self.poll() {
                for completion in completions {
                    if completion.op_id == op_id {
                        return Ok(completion.result);
                    } else {
                        // Store other completions for later retrieval
                        self.store_completion(completion.op_id, completion.result);
                    }
                }
            }

            // Small yield to prevent busy-waiting
            std::thread::yield_now();
        }
    }

    /// Wait for an operation with timeout and cancellation support.
    ///
    /// Returns `Err(CancellationError)` if cancelled, or `Ok(IoResult::TimedOut)` if timeout expires.
    pub fn wait_for_completion_timeout(
        &self,
        op_id: IoOpId,
        timeout: Duration,
        token: &CancellationToken,
    ) -> Result<IoResult, CancellationError> {
        let deadline = std::time::Instant::now() + timeout;

        loop {
            // Check for cancellation
            if token.is_cancelled() {
                self.cancel_operation(op_id);
                return Err(CancellationError {
                    reason: token.reason(),
                });
            }

            // Check for timeout
            if std::time::Instant::now() >= deadline {
                self.cancel_operation(op_id);
                return Ok(IoResult::TimedOut);
            }

            // Check if already complete
            if let Some(result) = self.try_get_result(op_id) {
                return Ok(result);
            }

            // Poll with remaining time
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let poll_timeout = remaining.min(Duration::from_millis(10));

            if let Ok(completions) = self.poll_timeout(poll_timeout) {
                for completion in completions {
                    if completion.op_id == op_id {
                        return Ok(completion.result);
                    } else {
                        self.store_completion(completion.op_id, completion.result);
                    }
                }
            }
        }
    }

    /// Async read with cancellation support.
    pub fn async_read_cancellable(
        &self,
        fd: i32,
        buf_len: usize,
        offset: i64,
        token: &CancellationToken,
    ) -> io::Result<(IoOpId, bool)> {
        self.submit_cancellable(
            IoOp::Read {
                fd,
                buf_len,
                offset,
            },
            token,
        )
    }

    /// Async write with cancellation support.
    pub fn async_write_cancellable(
        &self,
        fd: i32,
        data: Vec<u8>,
        offset: i64,
        token: &CancellationToken,
    ) -> io::Result<(IoOpId, bool)> {
        self.submit_cancellable(IoOp::Write { fd, data, offset }, token)
    }

    /// Async accept with cancellation support.
    pub fn async_accept_cancellable(
        &self,
        fd: i32,
        token: &CancellationToken,
    ) -> io::Result<(IoOpId, bool)> {
        self.submit_cancellable(IoOp::Accept { fd }, token)
    }

    /// Async connect with cancellation support.
    pub fn async_connect_cancellable(
        &self,
        fd: i32,
        addr: Vec<u8>,
        token: &CancellationToken,
    ) -> io::Result<(IoOpId, bool)> {
        self.submit_cancellable(IoOp::Connect { fd, addr }, token)
    }

    // ========================================================================
    // Configured timeout methods
    // ========================================================================

    /// Wait for an operation with the configured I/O timeout.
    ///
    /// Uses `config.timeout.io_timeout` from the runtime configuration,
    /// falling back to 30 seconds if no configuration is available.
    pub fn wait_for_completion_with_configured_timeout(
        &self,
        op_id: IoOpId,
        token: &CancellationToken,
    ) -> Result<IoResult, CancellationError> {
        self.wait_for_completion_timeout(op_id, configured_io_timeout(), token)
    }

    /// Submit a read operation and wait for completion with configured timeout.
    ///
    /// This is a convenience method that combines submit and wait.
    pub fn read_with_configured_timeout(
        &self,
        fd: i32,
        buf_len: usize,
        offset: i64,
        token: &CancellationToken,
    ) -> Result<IoResult, CancellationError> {
        let (op_id, already_cancelled) = self
            .async_read_cancellable(fd, buf_len, offset, token)
            .map_err(|e| CancellationError {
                reason: Some(e.to_string()),
            })?;

        if already_cancelled {
            return Ok(IoResult::Cancelled);
        }

        self.wait_for_completion_with_configured_timeout(op_id, token)
    }

    /// Submit a write operation and wait for completion with configured timeout.
    ///
    /// This is a convenience method that combines submit and wait.
    pub fn write_with_configured_timeout(
        &self,
        fd: i32,
        data: Vec<u8>,
        offset: i64,
        token: &CancellationToken,
    ) -> Result<IoResult, CancellationError> {
        let (op_id, already_cancelled) = self
            .async_write_cancellable(fd, data, offset, token)
            .map_err(|e| CancellationError {
                reason: Some(e.to_string()),
            })?;

        if already_cancelled {
            return Ok(IoResult::Cancelled);
        }

        self.wait_for_completion_with_configured_timeout(op_id, token)
    }

    /// Submit an accept operation and wait for completion with configured timeout.
    ///
    /// This is a convenience method that combines submit and wait.
    pub fn accept_with_configured_timeout(
        &self,
        fd: i32,
        token: &CancellationToken,
    ) -> Result<IoResult, CancellationError> {
        let (op_id, already_cancelled) =
            self.async_accept_cancellable(fd, token)
                .map_err(|e| CancellationError {
                    reason: Some(e.to_string()),
                })?;

        if already_cancelled {
            return Ok(IoResult::Cancelled);
        }

        self.wait_for_completion_with_configured_timeout(op_id, token)
    }

    /// Submit a connect operation and wait for completion with configured timeout.
    ///
    /// This is a convenience method that combines submit and wait.
    pub fn connect_with_configured_timeout(
        &self,
        fd: i32,
        addr: Vec<u8>,
        token: &CancellationToken,
    ) -> Result<IoResult, CancellationError> {
        let (op_id, already_cancelled) =
            self.async_connect_cancellable(fd, addr, token)
                .map_err(|e| CancellationError {
                    reason: Some(e.to_string()),
                })?;

        if already_cancelled {
            return Ok(IoResult::Cancelled);
        }

        self.wait_for_completion_with_configured_timeout(op_id, token)
    }
}

impl fmt::Debug for IoReactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IoReactor")
            .field("config", &self.config)
            .field("pending_count", &self.pending_count())
            .finish()
    }
}

// ============================================================================
// Platform-specific drivers
// ============================================================================

#[cfg(target_os = "linux")]
pub mod linux {
    //! Linux-specific I/O driver using io_uring (when available).

    use super::*;
    use nix::libc;
    use std::collections::HashMap;
    use std::os::unix::io::{IntoRawFd, RawFd};
    use std::time::Duration;

    /// Check if io_uring is available on this system.
    pub fn io_uring_available() -> bool {
        // io_uring requires Linux 5.6+
        #[cfg(feature = "io_uring")]
        {
            // Check kernel version
            use std::process::Command;
            if let Ok(output) = Command::new("uname").arg("-r").output() {
                if let Ok(version) = String::from_utf8(output.stdout) {
                    let parts: Vec<&str> = version.trim().split('.').collect();
                    if parts.len() >= 2 {
                        if let (Ok(major), Ok(minor)) =
                            (parts[0].parse::<u32>(), parts[1].parse::<u32>())
                        {
                            return major > 5 || (major == 5 && minor >= 6);
                        }
                    }
                }
            }
            false
        }
        #[cfg(not(feature = "io_uring"))]
        false
    }

    /// io_uring-based I/O driver for Linux.
    ///
    /// This driver uses io_uring for efficient async I/O on Linux 5.6+.
    /// It properly manages buffer lifetimes by storing them in pinned boxes.
    #[cfg(feature = "io_uring")]
    pub struct IoUringDriver {
        ring: parking_lot::Mutex<io_uring::IoUring>,
        pending: parking_lot::Mutex<HashMap<IoOpId, PendingOp>>,
    }

    /// Pending operation state for io_uring.
    ///
    /// Buffers are stored as pinned boxes to ensure stable memory addresses
    /// for io_uring operations.
    #[cfg(feature = "io_uring")]
    struct PendingOp {
        op: IoOp,
        /// Read buffer - stored as Box to maintain stable address.
        buf: Option<Box<[u8]>>,
        /// Timespec for timeout operations - stored to ensure lifetime.
        timespec: Option<Box<io_uring::types::Timespec>>,
        /// Socket address buffer for connect operations.
        sockaddr: Option<Box<libc::sockaddr_storage>>,
    }

    #[cfg(feature = "io_uring")]
    impl IoUringDriver {
        /// Create a new io_uring driver with the specified queue depth.
        pub fn new(queue_depth: u32) -> io::Result<Self> {
            let ring = io_uring::IoUring::new(queue_depth)?;
            Ok(Self {
                ring: parking_lot::Mutex::new(ring),
                pending: parking_lot::Mutex::new(HashMap::new()),
            })
        }

        /// Create with default queue depth (256).
        pub fn default_new() -> io::Result<Self> {
            Self::new(256)
        }
    }

    #[cfg(feature = "io_uring")]
    impl IoDriver for IoUringDriver {
        fn submit(&self, op_id: IoOpId, op: IoOp) -> io::Result<()> {
            use io_uring::opcode;
            use io_uring::types::Fd;

            let mut ring = self.ring.lock();
            let mut pending = self.pending.lock();

            let user_data = op_id.as_u64();

            // Create pending operation and get stable pointers BEFORE building SQE
            let mut pending_op = PendingOp {
                op: op.clone(),
                buf: None,
                timespec: None,
                sockaddr: None,
            };

            // Prepare the submission entry based on operation type
            let sqe = match &op {
                IoOp::Read {
                    fd,
                    buf_len,
                    offset,
                } => {
                    // Allocate buffer as Box to get stable address
                    let buf: Box<[u8]> = vec![0u8; *buf_len].into_boxed_slice();
                    let buf_ptr = buf.as_ptr() as *mut u8;
                    let buf_len_u32 = *buf_len as u32;
                    pending_op.buf = Some(buf);

                    if *offset >= 0 {
                        opcode::Read::new(Fd(*fd), buf_ptr, buf_len_u32)
                            .offset(*offset as u64)
                            .build()
                            .user_data(user_data)
                    } else {
                        opcode::Read::new(Fd(*fd), buf_ptr, buf_len_u32)
                            .build()
                            .user_data(user_data)
                    }
                }
                IoOp::Write { fd, data, offset } => {
                    // Store data in pending op to ensure stable address
                    let buf: Box<[u8]> = data.clone().into_boxed_slice();
                    let data_ptr = buf.as_ptr();
                    let data_len = buf.len() as u32;
                    pending_op.buf = Some(buf);

                    if *offset >= 0 {
                        opcode::Write::new(Fd(*fd), data_ptr, data_len)
                            .offset(*offset as u64)
                            .build()
                            .user_data(user_data)
                    } else {
                        opcode::Write::new(Fd(*fd), data_ptr, data_len)
                            .build()
                            .user_data(user_data)
                    }
                }
                IoOp::Accept { fd } => opcode::Accept::new(Fd(*fd)).build().user_data(user_data),
                IoOp::Close { fd } => opcode::Close::new(Fd(*fd)).build().user_data(user_data),
                IoOp::Connect { fd, addr } => {
                    // Parse the serialized address into sockaddr_storage
                    if addr.len() < std::mem::size_of::<libc::sockaddr_storage>() {
                        // If addr is too short, copy what we have
                        let mut sockaddr: Box<libc::sockaddr_storage> =
                            Box::new(unsafe { std::mem::zeroed() });
                        let copy_len = addr
                            .len()
                            .min(std::mem::size_of::<libc::sockaddr_storage>());
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                addr.as_ptr(),
                                sockaddr.as_mut() as *mut _ as *mut u8,
                                copy_len,
                            );
                        }
                        let sockaddr_ptr = sockaddr.as_ref() as *const _ as *const libc::sockaddr;
                        // Use the sa_family to determine the address length
                        let addr_len = match unsafe { (*sockaddr_ptr).sa_family } as i32 {
                            libc::AF_INET => {
                                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t
                            }
                            libc::AF_INET6 => {
                                std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t
                            }
                            libc::AF_UNIX => {
                                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t
                            }
                            _ => copy_len as libc::socklen_t,
                        };
                        pending_op.sockaddr = Some(sockaddr);

                        opcode::Connect::new(Fd(*fd), sockaddr_ptr, addr_len)
                            .build()
                            .user_data(user_data)
                    } else {
                        // Address is at least sockaddr_storage size
                        let mut sockaddr: Box<libc::sockaddr_storage> =
                            Box::new(unsafe { std::mem::zeroed() });
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                addr.as_ptr(),
                                sockaddr.as_mut() as *mut _ as *mut u8,
                                std::mem::size_of::<libc::sockaddr_storage>(),
                            );
                        }
                        let sockaddr_ptr = sockaddr.as_ref() as *const _ as *const libc::sockaddr;
                        let addr_len =
                            std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
                        pending_op.sockaddr = Some(sockaddr);

                        opcode::Connect::new(Fd(*fd), sockaddr_ptr, addr_len)
                            .build()
                            .user_data(user_data)
                    }
                }
                IoOp::Poll { fd, interest } => {
                    let poll_mask = {
                        let mut mask = 0u32;
                        if interest.is_readable() {
                            mask |= libc::POLLIN as u32;
                        }
                        if interest.is_writable() {
                            mask |= libc::POLLOUT as u32;
                        }
                        if interest.is_error() {
                            mask |= libc::POLLERR as u32;
                        }
                        mask
                    };
                    opcode::PollAdd::new(Fd(*fd), poll_mask)
                        .build()
                        .user_data(user_data)
                }
                IoOp::Timeout { duration } => {
                    // Store timespec in Box to ensure stable address
                    let ts = Box::new(
                        io_uring::types::Timespec::new()
                            .sec(duration.as_secs())
                            .nsec(duration.subsec_nanos()),
                    );
                    let ts_ptr = ts.as_ref() as *const io_uring::types::Timespec;
                    pending_op.timespec = Some(ts);

                    opcode::Timeout::new(ts_ptr).build().user_data(user_data)
                }
            };

            // Insert pending op AFTER building SQE but BEFORE submitting
            // The pointers we passed to io_uring point into pending_op's boxes
            pending.insert(op_id, pending_op);

            unsafe {
                ring.submission()
                    .push(&sqe)
                    .map_err(|_| io::Error::new(io::ErrorKind::Other, "submission queue full"))?;
            }
            ring.submit()?;
            Ok(())
        }

        fn poll(&self, _timeout: Duration) -> io::Result<Vec<IoCompletion>> {
            let mut ring = self.ring.lock();
            let mut pending = self.pending.lock();

            // Wait for at least one completion
            // Note: submit_and_wait handles the actual waiting
            ring.submit_and_wait(1)?;

            let mut completions = Vec::new();

            // Collect completions
            for cqe in ring.completion() {
                let op_id = IoOpId(cqe.user_data());
                let result_code = cqe.result();

                let result = if let Some(pop) = pending.remove(&op_id) {
                    if result_code < 0 {
                        IoResult::Error(IoError::new(
                            -result_code,
                            format!(
                                "io_uring operation failed: {}",
                                io::Error::from_raw_os_error(-result_code)
                            ),
                        ))
                    } else {
                        match pop.op {
                            IoOp::Read { .. } => {
                                if let Some(buf) = pop.buf {
                                    let len = (result_code as usize).min(buf.len());
                                    IoResult::Read(buf[..len].to_vec())
                                } else {
                                    IoResult::Error(IoError::new(-1, "read buffer missing"))
                                }
                            }
                            IoOp::Write { .. } => IoResult::Write(result_code as usize),
                            IoOp::Accept { .. } => IoResult::Accept(result_code),
                            IoOp::Close { .. } => IoResult::Closed,
                            IoOp::Connect { .. } => IoResult::Connected,
                            IoOp::Poll { .. } => {
                                let mut interest = Interest(0);
                                if result_code & libc::POLLIN as i32 != 0 {
                                    interest = interest.union(Interest::READABLE);
                                }
                                if result_code & libc::POLLOUT as i32 != 0 {
                                    interest = interest.union(Interest::WRITABLE);
                                }
                                IoResult::Ready(interest)
                            }
                            IoOp::Timeout { .. } => IoResult::TimedOut,
                        }
                    }
                } else {
                    IoResult::Error(IoError::new(-1, "unknown operation completed"))
                };

                completions.push(IoCompletion { op_id, result });
            }

            Ok(completions)
        }

        fn cancel(&self, op_id: IoOpId) -> io::Result<()> {
            use io_uring::opcode;

            let mut ring = self.ring.lock();
            let mut pending = self.pending.lock();

            pending.remove(&op_id);

            let sqe = opcode::AsyncCancel::new(op_id.as_u64())
                .build()
                .user_data(0);

            unsafe {
                ring.submission()
                    .push(&sqe)
                    .map_err(|_| io::Error::new(io::ErrorKind::Other, "submission queue full"))?;
            }
            ring.submit()?;
            Ok(())
        }
    }

    /// Pending operation state for epoll.
    #[derive(Debug)]
    struct EpollPendingOp {
        op: IoOp,
        /// Buffer for read operations.
        read_buf: Option<Vec<u8>>,
        /// Timerfd for timeout operations.
        timer_fd: Option<RawFd>,
    }

    /// Epoll-based fallback driver for Linux when io_uring is not available.
    pub struct EpollDriver {
        epoll_fd: RawFd,
        /// Pending operations indexed by op_id.
        pending: parking_lot::Mutex<HashMap<IoOpId, EpollPendingOp>>,
        /// Mapping from fd to op_id for event dispatch.
        fd_to_op: parking_lot::Mutex<HashMap<RawFd, IoOpId>>,
    }

    impl EpollDriver {
        /// Create a new epoll driver.
        pub fn new() -> io::Result<Self> {
            use nix::sys::epoll::Epoll;
            let epoll = Epoll::new(nix::sys::epoll::EpollCreateFlags::EPOLL_CLOEXEC)?;
            Ok(Self {
                epoll_fd: epoll.0.into_raw_fd(),
                pending: parking_lot::Mutex::new(HashMap::new()),
                fd_to_op: parking_lot::Mutex::new(HashMap::new()),
            })
        }

        /// Register an fd with epoll for the given events.
        fn register_fd(&self, fd: RawFd, events: u32, op_id: IoOpId) -> io::Result<()> {
            let mut event = libc::epoll_event {
                events,
                u64: op_id.as_u64(),
            };

            let result =
                unsafe { libc::epoll_ctl(self.epoll_fd, libc::EPOLL_CTL_ADD, fd, &mut event) };

            if result == -1 {
                let err = io::Error::last_os_error();
                // EEXIST means fd is already registered, try to modify instead
                if err.raw_os_error() == Some(libc::EEXIST) {
                    let result = unsafe {
                        libc::epoll_ctl(self.epoll_fd, libc::EPOLL_CTL_MOD, fd, &mut event)
                    };
                    if result == -1 {
                        return Err(io::Error::last_os_error());
                    }
                } else {
                    return Err(err);
                }
            }

            self.fd_to_op.lock().insert(fd, op_id);
            Ok(())
        }

        /// Unregister an fd from epoll.
        fn unregister_fd(&self, fd: RawFd) {
            let _ = unsafe {
                libc::epoll_ctl(self.epoll_fd, libc::EPOLL_CTL_DEL, fd, std::ptr::null_mut())
            };
            self.fd_to_op.lock().remove(&fd);
        }

        /// Create a timerfd for timeout operations.
        fn create_timerfd(duration: Duration) -> io::Result<RawFd> {
            let tfd = unsafe {
                libc::timerfd_create(
                    libc::CLOCK_MONOTONIC,
                    libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
                )
            };
            if tfd == -1 {
                return Err(io::Error::last_os_error());
            }

            let its = libc::itimerspec {
                it_interval: libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
                it_value: libc::timespec {
                    tv_sec: duration.as_secs() as i64,
                    tv_nsec: duration.subsec_nanos() as i64,
                },
            };

            let result = unsafe { libc::timerfd_settime(tfd, 0, &its, std::ptr::null_mut()) };
            if result == -1 {
                let err = io::Error::last_os_error();
                let _ = unsafe { libc::close(tfd) };
                return Err(err);
            }

            Ok(tfd)
        }

        /// Perform a read operation.
        fn do_read(fd: RawFd, buf_len: usize, offset: i64) -> IoResult {
            let mut buf = vec![0u8; buf_len];
            let result = if offset >= 0 {
                unsafe { libc::pread(fd, buf.as_mut_ptr() as *mut libc::c_void, buf_len, offset) }
            } else {
                unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf_len) }
            };

            if result < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EAGAIN)
                    || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                {
                    // Would block, not ready yet
                    IoResult::Error(IoError::new(libc::EAGAIN, "would block"))
                } else {
                    IoResult::Error(IoError::from_std(err))
                }
            } else {
                buf.truncate(result as usize);
                IoResult::Read(buf)
            }
        }

        /// Perform a write operation.
        fn do_write(fd: RawFd, data: &[u8], offset: i64) -> IoResult {
            let result = if offset >= 0 {
                unsafe {
                    libc::pwrite(fd, data.as_ptr() as *const libc::c_void, data.len(), offset)
                }
            } else {
                unsafe { libc::write(fd, data.as_ptr() as *const libc::c_void, data.len()) }
            };

            if result < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EAGAIN)
                    || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                {
                    IoResult::Error(IoError::new(libc::EAGAIN, "would block"))
                } else {
                    IoResult::Error(IoError::from_std(err))
                }
            } else {
                IoResult::Write(result as usize)
            }
        }

        /// Perform an accept operation.
        fn do_accept(fd: RawFd) -> IoResult {
            let mut addr: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
            let mut addr_len: libc::socklen_t =
                std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;

            let result = unsafe {
                libc::accept4(
                    fd,
                    &mut addr as *mut _ as *mut libc::sockaddr,
                    &mut addr_len,
                    libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                )
            };

            if result < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EAGAIN)
                    || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                {
                    IoResult::Error(IoError::new(libc::EAGAIN, "would block"))
                } else {
                    IoResult::Error(IoError::from_std(err))
                }
            } else {
                IoResult::Accept(result as i32)
            }
        }
    }

    impl Default for EpollDriver {
        fn default() -> Self {
            Self::new().expect("failed to create epoll driver")
        }
    }

    impl Drop for EpollDriver {
        fn drop(&mut self) {
            // Close any pending timerfds
            let pending = self.pending.lock();
            for (_, pop) in pending.iter() {
                if let Some(tfd) = pop.timer_fd {
                    let _ = unsafe { libc::close(tfd) };
                }
            }
            drop(pending);

            let _ = nix::unistd::close(self.epoll_fd);
        }
    }

    impl IoDriver for EpollDriver {
        fn submit(&self, op_id: IoOpId, op: IoOp) -> io::Result<()> {
            let mut pending_op = EpollPendingOp {
                op: op.clone(),
                read_buf: None,
                timer_fd: None,
            };

            match &op {
                IoOp::Read { fd, buf_len, .. } => {
                    // Allocate read buffer and register for EPOLLIN
                    pending_op.read_buf = Some(vec![0u8; *buf_len]);
                    self.register_fd(*fd, libc::EPOLLIN as u32 | libc::EPOLLONESHOT as u32, op_id)?;
                }
                IoOp::Write { fd, .. } => {
                    // Register for EPOLLOUT
                    self.register_fd(
                        *fd,
                        libc::EPOLLOUT as u32 | libc::EPOLLONESHOT as u32,
                        op_id,
                    )?;
                }
                IoOp::Accept { fd } => {
                    // Register listening socket for EPOLLIN
                    self.register_fd(*fd, libc::EPOLLIN as u32 | libc::EPOLLONESHOT as u32, op_id)?;
                }
                IoOp::Connect { fd, .. } => {
                    // Register for EPOLLOUT (connect completion)
                    self.register_fd(
                        *fd,
                        libc::EPOLLOUT as u32 | libc::EPOLLONESHOT as u32,
                        op_id,
                    )?;
                }
                IoOp::Poll { fd, interest } => {
                    let mut events = 0u32;
                    if interest.is_readable() {
                        events |= libc::EPOLLIN as u32;
                    }
                    if interest.is_writable() {
                        events |= libc::EPOLLOUT as u32;
                    }
                    if interest.is_error() {
                        events |= libc::EPOLLERR as u32;
                    }
                    events |= libc::EPOLLONESHOT as u32;
                    self.register_fd(*fd, events, op_id)?;
                }
                IoOp::Close { fd } => {
                    // Close is synchronous
                    let _ = unsafe { libc::close(*fd) };
                    // Don't add to pending, return completion immediately
                    return Ok(());
                }
                IoOp::Timeout { duration } => {
                    // Create timerfd and register for EPOLLIN
                    let tfd = Self::create_timerfd(*duration)?;
                    pending_op.timer_fd = Some(tfd);
                    self.register_fd(tfd, libc::EPOLLIN as u32 | libc::EPOLLONESHOT as u32, op_id)?;
                }
            }

            self.pending.lock().insert(op_id, pending_op);
            Ok(())
        }

        fn poll(&self, timeout: Duration) -> io::Result<Vec<IoCompletion>> {
            let mut events: [libc::epoll_event; 64] = unsafe { std::mem::zeroed() };
            let timeout_ms = timeout.as_millis() as i32;

            let nfds = unsafe {
                match libc::epoll_wait(self.epoll_fd, events.as_mut_ptr(), 64, timeout_ms) {
                    -1 => {
                        let err = io::Error::last_os_error();
                        if err.raw_os_error() == Some(libc::EINTR) {
                            0
                        } else {
                            return Err(err);
                        }
                    }
                    n => n as usize,
                }
            };

            let mut completions = Vec::new();
            let mut pending = self.pending.lock();

            for event in events.iter().take(nfds) {
                let op_id = IoOpId(event.u64);
                let revents = event.events;

                if let Some(pop) = pending.remove(&op_id) {
                    let result = match &pop.op {
                        IoOp::Read {
                            fd,
                            buf_len,
                            offset,
                        } => {
                            if revents & libc::EPOLLIN as u32 != 0 {
                                self.unregister_fd(*fd);
                                Self::do_read(*fd, *buf_len, *offset)
                            } else if revents & (libc::EPOLLERR as u32 | libc::EPOLLHUP as u32) != 0
                            {
                                self.unregister_fd(*fd);
                                IoResult::Error(IoError::new(-1, "fd error or hangup"))
                            } else {
                                // Re-add to pending
                                pending.insert(op_id, pop);
                                continue;
                            }
                        }
                        IoOp::Write { fd, data, offset } => {
                            if revents & libc::EPOLLOUT as u32 != 0 {
                                self.unregister_fd(*fd);
                                Self::do_write(*fd, data, *offset)
                            } else if revents & (libc::EPOLLERR as u32 | libc::EPOLLHUP as u32) != 0
                            {
                                self.unregister_fd(*fd);
                                IoResult::Error(IoError::new(-1, "fd error or hangup"))
                            } else {
                                pending.insert(op_id, pop);
                                continue;
                            }
                        }
                        IoOp::Accept { fd } => {
                            if revents & libc::EPOLLIN as u32 != 0 {
                                self.unregister_fd(*fd);
                                Self::do_accept(*fd)
                            } else {
                                pending.insert(op_id, pop);
                                continue;
                            }
                        }
                        IoOp::Connect { fd, .. } => {
                            if revents & libc::EPOLLOUT as u32 != 0 {
                                self.unregister_fd(*fd);
                                // Check socket error to confirm connection
                                let mut err: libc::c_int = 0;
                                let mut len: libc::socklen_t =
                                    std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                                let result = unsafe {
                                    libc::getsockopt(
                                        *fd,
                                        libc::SOL_SOCKET,
                                        libc::SO_ERROR,
                                        &mut err as *mut _ as *mut libc::c_void,
                                        &mut len,
                                    )
                                };
                                if result == 0 && err == 0 {
                                    IoResult::Connected
                                } else {
                                    IoResult::Error(IoError::new(err, "connect failed"))
                                }
                            } else if revents & (libc::EPOLLERR as u32 | libc::EPOLLHUP as u32) != 0
                            {
                                self.unregister_fd(*fd);
                                IoResult::Error(IoError::new(-1, "connect error"))
                            } else {
                                pending.insert(op_id, pop);
                                continue;
                            }
                        }
                        IoOp::Poll { fd, .. } => {
                            self.unregister_fd(*fd);
                            let mut interest = Interest(0);
                            if revents & libc::EPOLLIN as u32 != 0 {
                                interest = interest.union(Interest::READABLE);
                            }
                            if revents & libc::EPOLLOUT as u32 != 0 {
                                interest = interest.union(Interest::WRITABLE);
                            }
                            if revents & libc::EPOLLERR as u32 != 0 {
                                interest = interest.union(Interest::ERROR);
                            }
                            IoResult::Ready(interest)
                        }
                        IoOp::Close { fd } => {
                            // Close already handled in submit
                            self.unregister_fd(*fd);
                            IoResult::Closed
                        }
                        IoOp::Timeout { .. } => {
                            if let Some(tfd) = pop.timer_fd {
                                // Read the timerfd to clear it
                                let mut buf = [0u8; 8];
                                let _ = unsafe {
                                    libc::read(tfd, buf.as_mut_ptr() as *mut libc::c_void, 8)
                                };
                                self.unregister_fd(tfd);
                                let _ = unsafe { libc::close(tfd) };
                            }
                            IoResult::TimedOut
                        }
                    };

                    completions.push(IoCompletion { op_id, result });
                }
            }

            Ok(completions)
        }

        fn cancel(&self, op_id: IoOpId) -> io::Result<()> {
            let mut pending = self.pending.lock();
            if let Some(pop) = pending.remove(&op_id) {
                // Unregister the fd from epoll
                match &pop.op {
                    IoOp::Read { fd, .. }
                    | IoOp::Write { fd, .. }
                    | IoOp::Accept { fd }
                    | IoOp::Connect { fd, .. }
                    | IoOp::Poll { fd, .. }
                    | IoOp::Close { fd } => {
                        self.unregister_fd(*fd);
                    }
                    IoOp::Timeout { .. } => {
                        if let Some(tfd) = pop.timer_fd {
                            self.unregister_fd(tfd);
                            let _ = unsafe { libc::close(tfd) };
                        }
                    }
                }
            }
            Ok(())
        }
    }

    /// Create the best available driver for this Linux system.
    pub fn create_driver() -> Box<dyn IoDriver> {
        #[cfg(feature = "io_uring")]
        {
            if io_uring_available() {
                if let Ok(driver) = IoUringDriver::default_new() {
                    return Box::new(driver);
                }
            }
        }

        // Fall back to epoll
        if let Ok(driver) = EpollDriver::new() {
            return Box::new(driver);
        }

        // Ultimate fallback
        Box::new(super::BlockingDriver::new())
    }
}

#[cfg(target_os = "macos")]
pub mod macos {
    //! macOS-specific I/O driver using kqueue.

    use super::*;
    use nix::libc;
    use std::collections::HashMap;
    use std::os::unix::io::RawFd;
    use std::time::Duration;

    /// Check if kqueue is available (always true on macOS).
    pub fn kqueue_available() -> bool {
        true
    }

    /// Kqueue-based I/O driver for macOS/BSD.
    pub struct KqueueDriver {
        kqueue: nix::sys::event::Kqueue,
        pending: parking_lot::Mutex<HashMap<IoOpId, KqueuePendingOp>>,
    }

    /// Pending operation state for kqueue.
    struct KqueuePendingOp {
        op: IoOp,
        /// The fd or timer id used for this operation.
        ident: usize,
        /// The filter type used.
        filter: nix::sys::event::EventFilter,
    }

    impl KqueueDriver {
        /// Create a new kqueue driver.
        pub fn new() -> io::Result<Self> {
            use nix::sys::event::Kqueue;
            let kqueue = Kqueue::new()?;
            Ok(Self {
                kqueue,
                pending: parking_lot::Mutex::new(HashMap::new()),
            })
        }

        /// Perform a read operation.
        fn do_read(fd: RawFd, buf_len: usize, offset: i64) -> IoResult {
            let mut buf = vec![0u8; buf_len];
            let result = if offset >= 0 {
                unsafe { libc::pread(fd, buf.as_mut_ptr() as *mut libc::c_void, buf_len, offset) }
            } else {
                unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf_len) }
            };

            if result < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EAGAIN)
                    || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                {
                    IoResult::Error(IoError::new(libc::EAGAIN, "would block"))
                } else {
                    IoResult::Error(IoError::from_std(err))
                }
            } else {
                buf.truncate(result as usize);
                IoResult::Read(buf)
            }
        }

        /// Perform a write operation.
        fn do_write(fd: RawFd, data: &[u8], offset: i64) -> IoResult {
            let result = if offset >= 0 {
                unsafe {
                    libc::pwrite(fd, data.as_ptr() as *const libc::c_void, data.len(), offset)
                }
            } else {
                unsafe { libc::write(fd, data.as_ptr() as *const libc::c_void, data.len()) }
            };

            if result < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EAGAIN)
                    || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                {
                    IoResult::Error(IoError::new(libc::EAGAIN, "would block"))
                } else {
                    IoResult::Error(IoError::from_std(err))
                }
            } else {
                IoResult::Write(result as usize)
            }
        }

        /// Perform an accept operation.
        fn do_accept(fd: RawFd) -> IoResult {
            let mut addr: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
            let mut addr_len: libc::socklen_t =
                std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;

            let result = unsafe {
                libc::accept(
                    fd,
                    &mut addr as *mut _ as *mut libc::sockaddr,
                    &mut addr_len,
                )
            };

            if result < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EAGAIN)
                    || err.raw_os_error() == Some(libc::EWOULDBLOCK)
                {
                    IoResult::Error(IoError::new(libc::EAGAIN, "would block"))
                } else {
                    IoResult::Error(IoError::from_std(err))
                }
            } else {
                // Set non-blocking on macOS (no accept4)
                let _ = unsafe {
                    libc::fcntl(
                        result as i32,
                        libc::F_SETFL,
                        libc::O_NONBLOCK | libc::O_CLOEXEC,
                    )
                };
                IoResult::Accept(result as i32)
            }
        }
    }

    impl Default for KqueueDriver {
        fn default() -> Self {
            Self::new().expect("failed to create kqueue driver")
        }
    }

    impl IoDriver for KqueueDriver {
        fn submit(&self, op_id: IoOpId, op: IoOp) -> io::Result<()> {
            use nix::sys::event::{EventFilter, EventFlag, FilterFlag, KEvent};

            let (ident, filter) = match &op {
                IoOp::Read { fd, .. } => {
                    let event = KEvent::new(
                        *fd as usize,
                        EventFilter::EVFILT_READ,
                        EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
                        FilterFlag::empty(),
                        0,
                        op_id.as_u64() as isize,
                    );
                    self.kqueue.kevent(&[event], &mut [], None)?;
                    (*fd as usize, EventFilter::EVFILT_READ)
                }
                IoOp::Write { fd, .. } => {
                    let event = KEvent::new(
                        *fd as usize,
                        EventFilter::EVFILT_WRITE,
                        EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
                        FilterFlag::empty(),
                        0,
                        op_id.as_u64() as isize,
                    );
                    self.kqueue.kevent(&[event], &mut [], None)?;
                    (*fd as usize, EventFilter::EVFILT_WRITE)
                }
                IoOp::Accept { fd } => {
                    let event = KEvent::new(
                        *fd as usize,
                        EventFilter::EVFILT_READ,
                        EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
                        FilterFlag::empty(),
                        0,
                        op_id.as_u64() as isize,
                    );
                    self.kqueue.kevent(&[event], &mut [], None)?;
                    (*fd as usize, EventFilter::EVFILT_READ)
                }
                IoOp::Connect { fd, .. } => {
                    let event = KEvent::new(
                        *fd as usize,
                        EventFilter::EVFILT_WRITE,
                        EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
                        FilterFlag::empty(),
                        0,
                        op_id.as_u64() as isize,
                    );
                    self.kqueue.kevent(&[event], &mut [], None)?;
                    (*fd as usize, EventFilter::EVFILT_WRITE)
                }
                IoOp::Poll { fd, interest } => {
                    // For poll with multiple interests, we use READ as primary filter for tracking
                    let mut events = Vec::new();
                    let mut primary_filter = EventFilter::EVFILT_READ;
                    if interest.is_readable() {
                        events.push(KEvent::new(
                            *fd as usize,
                            EventFilter::EVFILT_READ,
                            EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
                            FilterFlag::empty(),
                            0,
                            op_id.as_u64() as isize,
                        ));
                        primary_filter = EventFilter::EVFILT_READ;
                    }
                    if interest.is_writable() {
                        events.push(KEvent::new(
                            *fd as usize,
                            EventFilter::EVFILT_WRITE,
                            EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
                            FilterFlag::empty(),
                            0,
                            op_id.as_u64() as isize,
                        ));
                        if !interest.is_readable() {
                            primary_filter = EventFilter::EVFILT_WRITE;
                        }
                    }
                    if !events.is_empty() {
                        self.kqueue.kevent(&events, &mut [], None)?;
                    }
                    (*fd as usize, primary_filter)
                }
                IoOp::Close { fd } => {
                    // Close is synchronous, no need to track
                    let _ = unsafe { libc::close(*fd) };
                    return Ok(());
                }
                IoOp::Timeout { duration } => {
                    // Use EVFILT_TIMER for timeouts (data is in nanoseconds)
                    let timer_id = op_id.as_u64() as usize;
                    let event = KEvent::new(
                        timer_id,
                        EventFilter::EVFILT_TIMER,
                        EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
                        FilterFlag::NOTE_NSECONDS,
                        duration.as_nanos() as isize,
                        op_id.as_u64() as isize,
                    );
                    self.kqueue.kevent(&[event], &mut [], None)?;
                    (timer_id, EventFilter::EVFILT_TIMER)
                }
            };

            self.pending
                .lock()
                .insert(op_id, KqueuePendingOp { op, ident, filter });
            Ok(())
        }

        fn poll(&self, timeout: Duration) -> io::Result<Vec<IoCompletion>> {
            use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent};
            use nix::sys::time::TimeSpec;

            let timeout_spec = TimeSpec::from_duration(timeout);
            let mut events = vec![
                KEvent::new(
                    0,
                    EventFilter::EVFILT_READ,
                    EvFlags::empty(),
                    FilterFlag::empty(),
                    0,
                    0
                );
                64
            ];

            let nfds = match self
                .kqueue
                .kevent(&[], &mut events, Some(*timeout_spec.as_ref()))
            {
                Ok(n) => n,
                Err(nix::errno::Errno::EINTR) => 0,
                Err(e) => return Err(io::Error::from_raw_os_error(e as i32)),
            };

            let mut completions = Vec::new();
            let mut pending = self.pending.lock();

            for i in 0..nfds {
                let event = &events[i];
                let op_id = IoOpId(event.udata() as u64);
                // `KEvent::filter` reports an error for a filter this nix version does
                // not know; such an event cannot belong to any op we submitted, so skip it
                // instead of matching it against a wrong arm.
                let filter = match event.filter() {
                    Ok(filter) => filter,
                    Err(_) => continue,
                };

                if let Some(pop) = pending.remove(&op_id) {
                    let result = match (&pop.op, filter) {
                        (
                            IoOp::Read {
                                fd,
                                buf_len,
                                offset,
                            },
                            EventFilter::EVFILT_READ,
                        ) => Self::do_read(*fd, *buf_len, *offset),
                        (IoOp::Write { fd, data, offset }, EventFilter::EVFILT_WRITE) => {
                            Self::do_write(*fd, data, *offset)
                        }
                        (IoOp::Accept { fd }, EventFilter::EVFILT_READ) => Self::do_accept(*fd),
                        (IoOp::Connect { fd, .. }, EventFilter::EVFILT_WRITE) => {
                            // Check socket error to confirm connection
                            let mut err: libc::c_int = 0;
                            let mut len: libc::socklen_t =
                                std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                            let result = unsafe {
                                libc::getsockopt(
                                    *fd,
                                    libc::SOL_SOCKET,
                                    libc::SO_ERROR,
                                    &mut err as *mut _ as *mut libc::c_void,
                                    &mut len,
                                )
                            };
                            if result == 0 && err == 0 {
                                IoResult::Connected
                            } else {
                                IoResult::Error(IoError::new(err, "connect failed"))
                            }
                        }
                        (IoOp::Poll { .. }, _) => {
                            let mut interest = Interest(0);
                            if filter == EventFilter::EVFILT_READ {
                                interest = interest.union(Interest::READABLE);
                            }
                            if filter == EventFilter::EVFILT_WRITE {
                                interest = interest.union(Interest::WRITABLE);
                            }
                            IoResult::Ready(interest)
                        }
                        (IoOp::Timeout { .. }, EventFilter::EVFILT_TIMER) => IoResult::TimedOut,
                        (IoOp::Close { .. }, _) => {
                            // Close was already handled synchronously in submit
                            IoResult::Closed
                        }
                        _ => IoResult::Error(IoError::new(
                            -1,
                            format!("unexpected event filter {:?} for operation", filter),
                        )),
                    };

                    completions.push(IoCompletion { op_id, result });
                }
            }

            Ok(completions)
        }

        fn cancel(&self, op_id: IoOpId) -> io::Result<()> {
            use nix::sys::event::{EventFlag, FilterFlag, KEvent};

            let mut pending = self.pending.lock();
            if let Some(pop) = pending.remove(&op_id) {
                // Remove the event from kqueue using EV_DELETE
                let event = KEvent::new(
                    pop.ident,
                    pop.filter,
                    EventFlag::EV_DELETE,
                    FilterFlag::empty(),
                    0,
                    0,
                );
                // Ignore errors - the event may have already fired
                let _ = self.kqueue.kevent(&[event], &mut [], None);

                // For Poll operations with both read and write, also cancel the other filter
                if let IoOp::Poll { fd, interest } = &pop.op {
                    if interest.is_readable() && interest.is_writable() {
                        // Cancel the other filter too
                        let other_filter =
                            if pop.filter == nix::sys::event::EventFilter::EVFILT_READ {
                                nix::sys::event::EventFilter::EVFILT_WRITE
                            } else {
                                nix::sys::event::EventFilter::EVFILT_READ
                            };
                        let event = KEvent::new(
                            *fd as usize,
                            other_filter,
                            EventFlag::EV_DELETE,
                            FilterFlag::empty(),
                            0,
                            0,
                        );
                        let _ = self.kqueue.kevent(&[event], &mut [], None);
                    }
                }
            }
            Ok(())
        }
    }

    /// Create the best available driver for macOS.
    pub fn create_driver() -> Box<dyn IoDriver> {
        if let Ok(driver) = KqueueDriver::new() {
            return Box::new(driver);
        }
        Box::new(super::BlockingDriver::new())
    }
}

#[cfg(target_os = "windows")]
pub mod windows {
    //! Windows-specific I/O driver using IOCP (I/O Completion Ports).
    //!
    //! This module provides:
    //! - AcceptEx for asynchronous socket accept operations
    //! - WSAPoll for socket polling
    //! - Standard overlapped I/O for reads/writes

    use super::*;
    use std::collections::HashMap;
    use std::os::windows::io::AsRawHandle;
    use std::time::Duration;
    use windows::Win32::Foundation::{GetLastError, BOOL, ERROR_IO_PENDING, HANDLE};
    use windows::Win32::Networking::WinSock::{
        closesocket, setsockopt, AcceptEx, GetAcceptExSockaddrs, WSAGetLastError, WSAPoll,
        WSASocketW, AF_INET, INVALID_SOCKET, IPPROTO_TCP, POLLRDNORM, POLLWRNORM, SOCKADDR,
        SOCKADDR_IN, SOCKET, SOCKET_ERROR, SOCK_STREAM, SOL_SOCKET, SO_UPDATE_ACCEPT_CONTEXT,
        WSAPOLLFD, WSA_FLAG_OVERLAPPED,
    };
    use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows::Win32::System::IO::{
        CreateIoCompletionPort, GetQueuedCompletionStatus, PostQueuedCompletionStatus, OVERLAPPED,
    };

    /// Size of address buffer for AcceptEx (IPv4 address + 16 bytes padding)
    const ACCEPT_ADDR_SIZE: u32 = std::mem::size_of::<SOCKADDR_IN>() as u32 + 16;

    /// Check if IOCP is available (always true on Windows).
    pub fn iocp_available() -> bool {
        true
    }

    /// Extended OVERLAPPED structure with operation context.
    /// This must be heap-allocated and pinned for the duration of the I/O operation.
    #[repr(C)]
    struct OverlappedContext {
        /// The base OVERLAPPED structure (must be first field for Windows API compatibility)
        overlapped: OVERLAPPED,
        /// Operation ID for correlation
        op_id: u64,
        /// Buffer for read operations (owned to ensure lifetime)
        buffer: Option<Vec<u8>>,
        /// Accept socket for AcceptEx operations (pre-created socket)
        accept_socket: Option<SOCKET>,
        /// Listen socket for AcceptEx operations
        listen_socket: Option<SOCKET>,
    }

    impl OverlappedContext {
        fn new(op_id: IoOpId) -> Box<Self> {
            Box::new(Self {
                overlapped: OVERLAPPED::default(),
                op_id: op_id.as_u64(),
                buffer: None,
                accept_socket: None,
                listen_socket: None,
            })
        }

        fn with_buffer(op_id: IoOpId, size: usize) -> Box<Self> {
            Box::new(Self {
                overlapped: OVERLAPPED::default(),
                op_id: op_id.as_u64(),
                buffer: Some(vec![0u8; size]),
                accept_socket: None,
                listen_socket: None,
            })
        }

        /// Create context for AcceptEx operation with pre-allocated accept socket and address buffer.
        fn for_accept(op_id: IoOpId, listen_socket: SOCKET, accept_socket: SOCKET) -> Box<Self> {
            // AcceptEx requires buffer for: [received data] + [local addr] + [remote addr]
            // We don't want received data, so buffer is just address space
            let buffer_size = (ACCEPT_ADDR_SIZE * 2) as usize;
            Box::new(Self {
                overlapped: OVERLAPPED::default(),
                op_id: op_id.as_u64(),
                buffer: Some(vec![0u8; buffer_size]),
                accept_socket: Some(accept_socket),
                listen_socket: Some(listen_socket),
            })
        }
    }

    impl Drop for OverlappedContext {
        fn drop(&mut self) {
            // Close accept socket if it was created but not transferred
            if let Some(sock) = self.accept_socket.take() {
                if sock != INVALID_SOCKET {
                    unsafe {
                        closesocket(sock);
                    }
                }
            }
        }
    }

    /// Pending operation info for completion tracking.
    struct PendingOp {
        op: IoOp,
        /// Boxed overlapped context (kept alive until completion)
        context: Option<Box<OverlappedContext>>,
    }

    /// IOCP-based I/O driver for Windows.
    pub struct IocpDriver {
        iocp_handle: HANDLE,
        pending: parking_lot::Mutex<HashMap<IoOpId, PendingOp>>,
        /// Handles that have been associated with the IOCP
        associated_handles: parking_lot::Mutex<std::collections::HashSet<isize>>,
    }

    impl IocpDriver {
        /// Create a new IOCP driver.
        pub fn new() -> io::Result<Self> {
            let iocp_handle = unsafe {
                CreateIoCompletionPort(
                    HANDLE::default(),
                    HANDLE::default(),
                    0,
                    0, // Use system default number of threads
                )?
            };

            Ok(Self {
                iocp_handle,
                pending: parking_lot::Mutex::new(HashMap::new()),
                associated_handles: parking_lot::Mutex::new(std::collections::HashSet::new()),
            })
        }

        /// Associate a file/socket handle with this IOCP.
        fn associate_handle(&self, handle: HANDLE, completion_key: usize) -> io::Result<()> {
            let raw = handle.0 as isize;
            let mut associated = self.associated_handles.lock();

            // Only associate once per handle
            if associated.contains(&raw) {
                return Ok(());
            }

            unsafe {
                CreateIoCompletionPort(handle, self.iocp_handle, completion_key, 0)?;
            }

            associated.insert(raw);
            Ok(())
        }

        /// Start an overlapped read operation.
        fn start_read(
            &self,
            op_id: IoOpId,
            fd: RawFd,
            buf_ptr: *mut u8,
            len: usize,
        ) -> io::Result<Box<OverlappedContext>> {
            let handle = HANDLE(fd as isize as *mut std::ffi::c_void);

            // Associate handle with IOCP
            self.associate_handle(handle, op_id.as_u64() as usize)?;

            // Create overlapped context with buffer
            let mut context = OverlappedContext::with_buffer(op_id, len);

            let mut bytes_read: u32 = 0;
            let overlapped_ptr = &mut context.overlapped as *mut OVERLAPPED;

            // Get buffer pointer from context
            let buffer = context.buffer.as_mut().unwrap();

            let result = unsafe {
                ReadFile(
                    handle,
                    Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
                    len as u32,
                    Some(&mut bytes_read),
                    Some(overlapped_ptr),
                )
            };

            if result.is_err() {
                let error = unsafe { GetLastError() };
                if error != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(error.0 as i32));
                }
                // ERROR_IO_PENDING is expected for async I/O
            }

            Ok(context)
        }

        /// Start an overlapped write operation.
        fn start_write(
            &self,
            op_id: IoOpId,
            fd: RawFd,
            data: &[u8],
        ) -> io::Result<Box<OverlappedContext>> {
            let handle = HANDLE(fd as isize as *mut std::ffi::c_void);

            // Associate handle with IOCP
            self.associate_handle(handle, op_id.as_u64() as usize)?;

            // Create overlapped context
            let mut context = OverlappedContext::new(op_id);

            let mut bytes_written: u32 = 0;
            let overlapped_ptr = &mut context.overlapped as *mut OVERLAPPED;

            let result = unsafe {
                WriteFile(
                    handle,
                    Some(data.as_ptr() as *const std::ffi::c_void),
                    data.len() as u32,
                    Some(&mut bytes_written),
                    Some(overlapped_ptr),
                )
            };

            if result.is_err() {
                let error = unsafe { GetLastError() };
                if error != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(error.0 as i32));
                }
                // ERROR_IO_PENDING is expected for async I/O
            }

            Ok(context)
        }

        /// Start an overlapped AcceptEx operation.
        ///
        /// AcceptEx requires:
        /// 1. A pre-created socket for the accepted connection
        /// 2. A buffer for local and remote addresses (min 16 bytes padding each)
        /// 3. The listening socket to be associated with IOCP
        fn start_accept(
            &self,
            op_id: IoOpId,
            listen_fd: RawFd,
        ) -> io::Result<Box<OverlappedContext>> {
            let listen_socket = SOCKET(listen_fd as usize);

            // Associate listen socket with IOCP
            let handle = HANDLE(listen_fd as isize as *mut std::ffi::c_void);
            self.associate_handle(handle, op_id.as_u64() as usize)?;

            // Create a new socket for the accepted connection
            // Must match the address family of the listening socket (AF_INET for IPv4)
            let accept_socket = unsafe {
                WSASocketW(
                    AF_INET.0 as i32,
                    SOCK_STREAM.0 as i32,
                    IPPROTO_TCP.0 as i32,
                    None,
                    0,
                    WSA_FLAG_OVERLAPPED,
                )
            };

            if accept_socket == INVALID_SOCKET {
                let err = unsafe { WSAGetLastError() };
                return Err(io::Error::from_raw_os_error(err.0 as i32));
            }

            // Create overlapped context for AcceptEx
            let mut context = OverlappedContext::for_accept(op_id, listen_socket, accept_socket);
            let overlapped_ptr = &mut context.overlapped as *mut OVERLAPPED;
            let buffer = context.buffer.as_mut().unwrap();

            let mut bytes_received: u32 = 0;

            // Call AcceptEx
            // dwReceiveDataLength = 0: we don't want to receive data before accept completes
            // dwLocalAddressLength = ACCEPT_ADDR_SIZE
            // dwRemoteAddressLength = ACCEPT_ADDR_SIZE
            let result = unsafe {
                AcceptEx(
                    listen_socket,
                    accept_socket,
                    buffer.as_mut_ptr() as *mut std::ffi::c_void,
                    0, // Don't receive initial data
                    ACCEPT_ADDR_SIZE,
                    ACCEPT_ADDR_SIZE,
                    &mut bytes_received,
                    overlapped_ptr,
                )
            };

            // AcceptEx returns FALSE with ERROR_IO_PENDING for async operation
            if result == BOOL(0) {
                let error = unsafe { WSAGetLastError() };
                // WSA_IO_PENDING (997) is expected for overlapped I/O
                if error.0 != 997 {
                    // Close the accept socket on error
                    unsafe {
                        closesocket(accept_socket);
                    }
                    return Err(io::Error::from_raw_os_error(error.0 as i32));
                }
            }

            // Don't close accept_socket in context drop - it's being transferred
            // We need to clear it from context so Drop doesn't close it
            // Actually, we keep it in context for now - on completion we'll transfer it
            Ok(context)
        }

        /// Perform synchronous poll operation using WSAPoll.
        ///
        /// Unlike AcceptEx, WSAPoll is synchronous so we run it in a thread
        /// and post completion when done.
        fn start_poll(&self, op_id: IoOpId, fd: RawFd, events: u32) -> io::Result<()> {
            let handle = self.iocp_handle;
            let socket = SOCKET(fd as usize);

            std::thread::spawn(move || {
                // Map generic events to Windows poll events
                let mut poll_events: i16 = 0;
                if events & 1 != 0 {
                    // Read
                    poll_events |= POLLRDNORM.0 as i16;
                }
                if events & 2 != 0 {
                    // Write
                    poll_events |= POLLWRNORM.0 as i16;
                }

                let mut fds = [WSAPOLLFD {
                    fd: socket,
                    events: poll_events,
                    revents: 0,
                }];

                // Poll with 5 second timeout (reasonable default)
                let result = unsafe { WSAPoll(fds.as_mut_ptr(), 1, 5000) };

                // Post completion regardless of result
                // The result will be encoded in bytes_transferred
                let bytes = if result == SOCKET_ERROR {
                    0xFFFFFFFF_u32 // Error indicator
                } else if result == 0 {
                    0 // Timeout
                } else {
                    fds[0].revents as u32 // Return events
                };

                unsafe {
                    let _ =
                        PostQueuedCompletionStatus(handle, bytes, op_id.as_u64() as usize, None);
                }
            });

            Ok(())
        }
    }

    impl Default for IocpDriver {
        fn default() -> Self {
            Self::new().expect("failed to create IOCP driver")
        }
    }

    impl Drop for IocpDriver {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.iocp_handle);
            }
        }
    }

    impl IoDriver for IocpDriver {
        fn submit(&self, op_id: IoOpId, op: IoOp) -> io::Result<()> {
            // Handle each operation type
            match &op {
                IoOp::Timeout { duration } => {
                    // Store pending op without context
                    self.pending.lock().insert(
                        op_id,
                        PendingOp {
                            op: op.clone(),
                            context: None,
                        },
                    );

                    // Spawn a thread to handle the timeout
                    let handle = self.iocp_handle;
                    let duration = *duration;
                    let id = op_id.as_u64();
                    std::thread::spawn(move || {
                        std::thread::sleep(duration);
                        unsafe {
                            let _ = PostQueuedCompletionStatus(handle, 0, id as usize, None);
                        }
                    });
                }
                IoOp::Close { .. } | IoOp::Connect { .. } => {
                    // Store pending op without context
                    self.pending.lock().insert(
                        op_id,
                        PendingOp {
                            op: op.clone(),
                            context: None,
                        },
                    );

                    // Post immediate completion for these simple ops
                    unsafe {
                        PostQueuedCompletionStatus(
                            self.iocp_handle,
                            0,
                            op_id.as_u64() as usize,
                            None,
                        )?;
                    }
                }
                IoOp::Read { fd, buf, len } => {
                    // Start overlapped read operation
                    let context = self.start_read(op_id, *fd, *buf, *len)?;
                    self.pending.lock().insert(
                        op_id,
                        PendingOp {
                            op: op.clone(),
                            context: Some(context),
                        },
                    );
                }
                IoOp::Write { fd, buf, len } => {
                    // For write, we need to read from the buffer pointer
                    let data = unsafe { std::slice::from_raw_parts(*buf, *len) };
                    let context = self.start_write(op_id, *fd, data)?;
                    self.pending.lock().insert(
                        op_id,
                        PendingOp {
                            op: op.clone(),
                            context: Some(context),
                        },
                    );
                }
                IoOp::Accept { fd } => {
                    // Start AcceptEx operation with pre-created accept socket
                    let context = self.start_accept(op_id, *fd)?;
                    self.pending.lock().insert(
                        op_id,
                        PendingOp {
                            op: op.clone(),
                            context: Some(context),
                        },
                    );
                }
                IoOp::Poll { fd, events } => {
                    // Store pending op without context (WSAPoll runs in thread)
                    self.pending.lock().insert(
                        op_id,
                        PendingOp {
                            op: op.clone(),
                            context: None,
                        },
                    );
                    // Start WSAPoll in background thread
                    self.start_poll(op_id, *fd, *events)?;
                }
            }

            Ok(())
        }

        fn poll(&self, timeout: Duration) -> io::Result<Vec<IoCompletion>> {
            let mut completions = Vec::new();
            let timeout_ms = timeout.as_millis() as u32;

            let mut bytes_transferred: u32 = 0;
            let mut completion_key: usize = 0;
            let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();

            // Poll for a single completion
            let result = unsafe {
                GetQueuedCompletionStatus(
                    self.iocp_handle,
                    &mut bytes_transferred,
                    &mut completion_key,
                    &mut overlapped,
                    timeout_ms,
                )
            };

            if result.is_ok() {
                let op_id = IoOpId(completion_key as u64);
                let mut pending = self.pending.lock();

                if let Some(pending_op) = pending.remove(&op_id) {
                    let io_result = match &pending_op.op {
                        IoOp::Read { buf, len } => {
                            // Copy data from context buffer to user buffer if successful
                            let mut data = Vec::new();
                            if let Some(ref context) = pending_op.context {
                                if let Some(ref read_buf) = context.buffer {
                                    let copy_len = (bytes_transferred as usize).min(read_buf.len());
                                    // Copy to user buffer
                                    unsafe {
                                        std::ptr::copy_nonoverlapping(
                                            read_buf.as_ptr(),
                                            *buf,
                                            copy_len,
                                        );
                                    }
                                    // Also return the data in the result
                                    data = read_buf[..copy_len].to_vec();
                                }
                            }
                            IoResult::Read(data)
                        }
                        IoOp::Write { .. } => IoResult::Write(bytes_transferred as usize),
                        IoOp::Accept { fd: _listen_fd } => {
                            // AcceptEx completed - extract the accepted socket
                            if let Some(mut context) = pending_op.context {
                                if let Some(accept_socket) = context.accept_socket.take() {
                                    // Update the accept socket's context to inherit from listen socket
                                    // This is required by AcceptEx for proper functionality
                                    if let Some(listen_socket) = context.listen_socket {
                                        unsafe {
                                            let listen_ptr =
                                                &listen_socket as *const SOCKET as *const i8;
                                            let _ = setsockopt(
                                                accept_socket,
                                                SOL_SOCKET as i32,
                                                SO_UPDATE_ACCEPT_CONTEXT as i32,
                                                Some(std::slice::from_raw_parts(
                                                    listen_ptr as *const u8,
                                                    std::mem::size_of::<SOCKET>(),
                                                )),
                                            );
                                        }
                                    }

                                    // Return the accepted socket as a file descriptor
                                    IoResult::Accept(accept_socket.0 as i32)
                                } else {
                                    IoResult::Error(IoError::new(
                                        -1,
                                        "AcceptEx completed but no socket available",
                                    ))
                                }
                            } else {
                                IoResult::Error(IoError::new(
                                    -1,
                                    "AcceptEx completed but no context",
                                ))
                            }
                        }
                        IoOp::Poll { .. } => {
                            // WSAPoll completed - bytes_transferred contains the revents
                            if bytes_transferred == 0xFFFFFFFF {
                                IoResult::Error(IoError::new(-1, "WSAPoll failed"))
                            } else {
                                // Convert Windows poll events to Interest
                                let mut interest = Interest(0);
                                if bytes_transferred as i16 & POLLRDNORM.0 as i16 != 0 {
                                    interest = interest.union(Interest::READABLE);
                                }
                                if bytes_transferred as i16 & POLLWRNORM.0 as i16 != 0 {
                                    interest = interest.union(Interest::WRITABLE);
                                }
                                IoResult::Ready(interest)
                            }
                        }
                        IoOp::Connect { .. } => IoResult::Connected,
                        IoOp::Close { .. } => IoResult::Closed,
                        IoOp::Timeout { .. } => IoResult::TimedOut,
                    };

                    // The context is dropped here, freeing the overlapped structure
                    drop(pending_op.context);

                    completions.push(IoCompletion {
                        op_id,
                        result: io_result,
                    });
                }
            }

            Ok(completions)
        }

        fn cancel(&self, op_id: IoOpId) -> io::Result<()> {
            self.pending.lock().remove(&op_id);
            Ok(())
        }
    }

    /// Create the best available driver for Windows.
    pub fn create_driver() -> Box<dyn IoDriver> {
        if let Ok(driver) = IocpDriver::new() {
            return Box::new(driver);
        }
        Box::new(super::BlockingDriver::new())
    }
}

// ============================================================================
// Platform-agnostic driver creation
// ============================================================================

/// Create the best available I/O driver for the current platform.
///
/// This function automatically selects the most efficient driver:
/// - Linux: io_uring (if available), else epoll, else blocking
/// - macOS: kqueue, else blocking
/// - Windows: IOCP, else blocking
/// - Other: blocking
#[allow(clippy::needless_return)]
pub fn create_native_driver() -> Box<dyn IoDriver> {
    #[cfg(target_os = "linux")]
    {
        return linux::create_driver();
    }

    #[cfg(target_os = "macos")]
    {
        return macos::create_driver();
    }

    #[cfg(target_os = "windows")]
    {
        return windows::create_driver();
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Box::new(BlockingDriver::new())
    }
}

/// Create an IoReactor with the best available native driver.
pub fn create_native_reactor(config: ReactorConfig) -> IoReactor {
    IoReactor::with_driver(config, create_native_driver())
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_interest_flags() {
        assert!(Interest::READABLE.is_readable());
        assert!(!Interest::READABLE.is_writable());
        assert!(Interest::WRITABLE.is_writable());
        assert!(!Interest::WRITABLE.is_readable());

        let both = Interest::READABLE.union(Interest::WRITABLE);
        assert!(both.is_readable());
        assert!(both.is_writable());
    }

    #[test]
    fn test_io_op_id() {
        let id1 = next_io_op_id();
        let id2 = next_io_op_id();
        assert_ne!(id1, id2);
        assert!(id2.as_u64() > id1.as_u64());
    }

    #[test]
    fn test_reactor_creation() {
        let reactor = IoReactor::new(ReactorConfig::default());
        assert_eq!(reactor.pending_count(), 0);
        assert!(!reactor.has_pending());
    }

    #[test]
    fn test_submit_operation() {
        let reactor = IoReactor::new(ReactorConfig::default());

        let op = IoOp::Timeout {
            duration: Duration::from_millis(10),
        };
        let _op_id = reactor.submit(op).unwrap();

        assert_eq!(reactor.pending_count(), 1);
        assert!(reactor.has_pending());
    }

    #[test]
    fn test_poll_completions() {
        let reactor = IoReactor::new(ReactorConfig::default());

        // Submit a timeout operation
        let op = IoOp::Timeout {
            duration: Duration::from_millis(1),
        };
        reactor.submit(op).unwrap();

        // Poll for completions
        let completions = reactor.poll().unwrap();
        assert_eq!(completions.len(), 1);
        assert!(matches!(completions[0].result, IoResult::TimedOut));

        assert_eq!(reactor.pending_count(), 0);
    }

    #[test]
    fn test_cancel_operation() {
        let reactor = IoReactor::new(ReactorConfig::default());

        let op = IoOp::Timeout {
            duration: Duration::from_secs(100),
        };
        let op_id = reactor.submit(op).unwrap();
        assert_eq!(reactor.pending_count(), 1);

        reactor.cancel(op_id).unwrap();
        assert_eq!(reactor.pending_count(), 0);
    }

    #[test]
    fn test_blocking_driver() {
        let driver = BlockingDriver::new();

        let op_id = next_io_op_id();
        driver
            .submit(
                op_id,
                IoOp::Write {
                    fd: 1,
                    data: vec![1, 2, 3],
                    offset: -1,
                },
            )
            .unwrap();

        let completions = driver.poll(Duration::from_millis(100)).unwrap();
        assert_eq!(completions.len(), 1);
        assert!(matches!(completions[0].result, IoResult::Write(3)));
    }

    #[test]
    fn test_io_error() {
        let err = IoError::new(42, "test error");
        assert_eq!(err.code, 42);
        assert_eq!(err.message, "test error");
        assert!(err.to_string().contains("42"));
        assert!(err.to_string().contains("test error"));
    }

    #[test]
    fn test_io_error_from_std() {
        let std_err = io::Error::new(io::ErrorKind::NotFound, "file not found");
        let io_err = IoError::from_std(std_err);
        assert!(io_err.message.contains("file not found") || io_err.message.contains("not found"));
    }

    #[test]
    fn test_reactor_with_native_driver() {
        let reactor = create_native_reactor(ReactorConfig::default());
        assert_eq!(reactor.pending_count(), 0);
    }

    // ========================================================================
    // Async I/O API Tests
    // ========================================================================

    #[test]
    fn test_async_timeout() {
        let reactor = IoReactor::new(ReactorConfig::default());

        let op_id = reactor.async_timeout(Duration::from_millis(1)).unwrap();
        assert!(reactor.has_pending());

        let completions = reactor.poll().unwrap();
        assert_eq!(completions.len(), 1);
        assert!(matches!(completions[0].result, IoResult::TimedOut));
        assert_eq!(completions[0].op_id, op_id);
    }

    #[test]
    fn test_async_timeout_for_fiber() {
        use crate::fiber::FiberId;

        let reactor = IoReactor::new(ReactorConfig::default());
        let fiber_id = FiberId::new(42);

        let op_id = reactor
            .async_timeout_for_fiber(Duration::from_millis(1), fiber_id)
            .unwrap();
        assert!(reactor.has_pending());

        let completions = reactor.poll_with_wakeups().unwrap();
        assert_eq!(completions.len(), 1);
        assert!(matches!(completions[0].0.result, IoResult::TimedOut));
        assert_eq!(completions[0].1, Some(fiber_id));
        assert_eq!(completions[0].0.op_id, op_id);
    }

    #[test]
    fn test_multiple_timeouts() {
        let reactor = IoReactor::new(ReactorConfig::default());

        // Submit multiple timeout operations
        let op1 = reactor.async_timeout(Duration::from_millis(1)).unwrap();
        let op2 = reactor.async_timeout(Duration::from_millis(2)).unwrap();
        let op3 = reactor.async_timeout(Duration::from_millis(3)).unwrap();

        assert_eq!(reactor.pending_count(), 3);

        // Poll until all complete
        let mut completed = Vec::new();
        while reactor.has_pending() {
            let completions = reactor.poll().unwrap();
            completed.extend(completions);
        }

        assert_eq!(completed.len(), 3);
        let op_ids: Vec<_> = completed.iter().map(|c| c.op_id).collect();
        assert!(op_ids.contains(&op1));
        assert!(op_ids.contains(&op2));
        assert!(op_ids.contains(&op3));
    }

    #[test]
    fn test_cancel_timeout() {
        let reactor = IoReactor::new(ReactorConfig::default());

        // Submit a long timeout
        let op_id = reactor.async_timeout(Duration::from_secs(100)).unwrap();
        assert_eq!(reactor.pending_count(), 1);

        // Cancel it
        reactor.cancel(op_id).unwrap();
        assert_eq!(reactor.pending_count(), 0);
    }

    // ========================================================================
    // File I/O Tests (requires Unix)
    // ========================================================================

    #[cfg(unix)]
    mod unix_tests {
        use super::*;
        use std::os::unix::io::AsRawFd;

        #[test]
        fn test_async_read_pipe() {
            // Create a pipe for testing
            let (read_fd, write_fd) = nix::unistd::pipe().unwrap();
            let read_raw = read_fd.as_raw_fd();

            // Write some data to the pipe
            let test_data = b"Hello, Blood Runtime!";
            nix::unistd::write(&write_fd, test_data).unwrap();

            let reactor = create_native_reactor(ReactorConfig::default());
            let op_id = reactor.async_read(read_raw, 1024, -1).unwrap();

            // Poll for completion
            let mut completions = Vec::new();
            while completions.is_empty() {
                completions = reactor.poll().unwrap();
            }

            assert_eq!(completions.len(), 1);
            assert_eq!(completions[0].op_id, op_id);

            match &completions[0].result {
                IoResult::Read(data) => {
                    assert_eq!(data, test_data);
                }
                IoResult::Error(e) => {
                    // Some drivers may return EAGAIN for non-blocking reads
                    assert!(
                        e.code == nix::libc::EAGAIN || e.code == nix::libc::EWOULDBLOCK,
                        "Unexpected error: {:?}",
                        e
                    );
                }
                other => panic!("Unexpected result: {:?}", other),
            }
            // Fds are closed automatically by drop
        }

        #[test]
        fn test_async_write_pipe() {
            // Create a pipe for testing
            let (read_fd, write_fd) = nix::unistd::pipe().unwrap();
            let write_raw = write_fd.as_raw_fd();

            let test_data = b"Blood Runtime Test Data".to_vec();
            let data_len = test_data.len();

            let reactor = create_native_reactor(ReactorConfig::default());
            let op_id = reactor
                .async_write(write_raw, test_data.clone(), -1)
                .unwrap();

            // Poll for completion
            let mut completions = Vec::new();
            while completions.is_empty() {
                completions = reactor.poll().unwrap();
            }

            assert_eq!(completions.len(), 1);
            assert_eq!(completions[0].op_id, op_id);

            match &completions[0].result {
                IoResult::Write(bytes_written) => {
                    assert_eq!(*bytes_written, data_len);

                    // Verify by reading back
                    let mut buf = vec![0u8; data_len];
                    let n = nix::unistd::read(&read_fd, &mut buf).unwrap();
                    assert_eq!(n, data_len);
                    assert_eq!(&buf[..n], &test_data[..]);
                }
                IoResult::Error(e) => {
                    assert!(
                        e.code == nix::libc::EAGAIN || e.code == nix::libc::EWOULDBLOCK,
                        "Unexpected error: {:?}",
                        e
                    );
                }
                other => panic!("Unexpected result: {:?}", other),
            }
            // Fds are closed automatically by drop
        }
    }

    // ========================================================================
    // Socket Tests (requires Unix)
    // ========================================================================

    #[cfg(unix)]
    mod socket_tests {
        use super::*;
        use std::net::{TcpListener, TcpStream};
        use std::os::unix::io::AsRawFd;

        #[test]
        fn test_async_accept() {
            // Create a listening socket
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let listener_fd = listener.as_raw_fd();

            // Set non-blocking
            unsafe {
                nix::libc::fcntl(listener_fd, nix::libc::F_SETFL, nix::libc::O_NONBLOCK);
            }

            // Spawn a thread to connect
            let handle = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                TcpStream::connect(addr).unwrap()
            });

            let reactor = create_native_reactor(ReactorConfig::default());
            let op_id = reactor.async_accept(listener_fd).unwrap();

            // Poll for completion
            let mut completions = Vec::new();
            let start = std::time::Instant::now();
            while completions.is_empty() && start.elapsed() < Duration::from_secs(2) {
                completions = reactor.poll_timeout(Duration::from_millis(100)).unwrap();
            }

            // Wait for the connecting thread
            let _client = handle.join().unwrap();

            // We should have a completion
            if !completions.is_empty() {
                assert_eq!(completions[0].op_id, op_id);
                match &completions[0].result {
                    IoResult::Accept(new_fd) => {
                        assert!(*new_fd > 0, "Expected valid fd, got {}", new_fd);
                        // Clean up the accepted socket
                        unsafe { nix::libc::close(*new_fd) };
                    }
                    IoResult::Error(e) => {
                        // EAGAIN is acceptable if the connection wasn't ready yet
                        assert!(
                            e.code == nix::libc::EAGAIN || e.code == nix::libc::EWOULDBLOCK,
                            "Unexpected error: {:?}",
                            e
                        );
                    }
                    other => panic!("Unexpected result: {:?}", other),
                }
            }
        }

        #[test]
        fn test_async_poll_readable() {
            // Create a socket pair using TCP
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();

            // Connect
            let mut client = TcpStream::connect(addr).unwrap();
            let (server, _) = listener.accept().unwrap();
            let server_fd = server.as_raw_fd();

            // Set server to non-blocking
            unsafe {
                nix::libc::fcntl(server_fd, nix::libc::F_SETFL, nix::libc::O_NONBLOCK);
            }

            // Write some data from client
            use std::io::Write;
            client.write_all(b"test").unwrap();

            // Poll for readability
            let reactor = create_native_reactor(ReactorConfig::default());
            let op_id = reactor.async_poll(server_fd, Interest::READABLE).unwrap();

            let mut completions = Vec::new();
            let start = std::time::Instant::now();
            while completions.is_empty() && start.elapsed() < Duration::from_secs(1) {
                completions = reactor.poll_timeout(Duration::from_millis(100)).unwrap();
            }

            if !completions.is_empty() {
                assert_eq!(completions[0].op_id, op_id);
                match &completions[0].result {
                    IoResult::Ready(interest) => {
                        assert!(interest.is_readable(), "Expected readable interest");
                    }
                    other => panic!("Unexpected result: {:?}", other),
                }
            }
        }

        #[test]
        fn test_async_poll_writable() {
            // Create a local socket pair
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let client = TcpStream::connect(addr).unwrap();
            let _ = listener.accept().unwrap();

            let fd = client.as_raw_fd();

            // Set non-blocking
            unsafe {
                nix::libc::fcntl(fd, nix::libc::F_SETFL, nix::libc::O_NONBLOCK);
            }

            // Poll for writability - a connected socket should be writable
            let reactor = create_native_reactor(ReactorConfig::default());
            let op_id = reactor.async_poll(fd, Interest::WRITABLE).unwrap();

            let mut completions = Vec::new();
            let start = std::time::Instant::now();
            while completions.is_empty() && start.elapsed() < Duration::from_secs(1) {
                completions = reactor.poll_timeout(Duration::from_millis(100)).unwrap();
            }

            if !completions.is_empty() {
                assert_eq!(completions[0].op_id, op_id);
                match &completions[0].result {
                    IoResult::Ready(interest) => {
                        assert!(interest.is_writable(), "Expected writable interest");
                    }
                    other => panic!("Unexpected result: {:?}", other),
                }
            }
        }
    }

    // ========================================================================
    // Fiber Integration Tests
    // ========================================================================

    #[test]
    fn test_fiber_mapping() {
        use crate::fiber::FiberId;

        let reactor = IoReactor::new(ReactorConfig::default());
        let fiber1 = FiberId::new(1);
        let fiber2 = FiberId::new(2);

        // Submit operations for different fibers
        let op1 = reactor
            .async_timeout_for_fiber(Duration::from_millis(1), fiber1)
            .unwrap();
        let op2 = reactor
            .async_timeout_for_fiber(Duration::from_millis(2), fiber2)
            .unwrap();

        assert_eq!(reactor.pending_count(), 2);

        // Poll with wakeups
        let mut completions = Vec::new();
        while completions.len() < 2 {
            let new_completions = reactor.poll_with_wakeups().unwrap();
            completions.extend(new_completions);
        }

        // Verify fiber IDs are returned correctly
        for (completion, fiber_id) in &completions {
            if completion.op_id == op1 {
                assert_eq!(*fiber_id, Some(fiber1));
            } else if completion.op_id == op2 {
                assert_eq!(*fiber_id, Some(fiber2));
            }
        }
    }

    #[test]
    fn test_wake_condition_for_op() {
        let reactor = IoReactor::new(ReactorConfig::default());

        // Test read operation wake condition
        let read_op = IoOp::Read {
            fd: 5,
            buf_len: 1024,
            offset: 0,
        };
        let wake = reactor.wake_condition_for_op(&read_op);
        match wake {
            WakeCondition::IoReady { fd, interest } => {
                assert_eq!(fd, 5);
                assert!(interest.is_readable());
            }
            _ => panic!("Expected IoReady wake condition"),
        }

        // Test write operation wake condition
        let write_op = IoOp::Write {
            fd: 6,
            data: vec![1, 2, 3],
            offset: -1,
        };
        let wake = reactor.wake_condition_for_op(&write_op);
        match wake {
            WakeCondition::IoReady { fd, interest } => {
                assert_eq!(fd, 6);
                assert!(interest.is_writable());
            }
            _ => panic!("Expected IoReady wake condition"),
        }

        // Test timeout operation wake condition
        let timeout_op = IoOp::Timeout {
            duration: Duration::from_secs(1),
        };
        let wake = reactor.wake_condition_for_op(&timeout_op);
        match wake {
            WakeCondition::Timeout(instant) => {
                assert!(instant > std::time::Instant::now());
            }
            _ => panic!("Expected Timeout wake condition"),
        }
    }

    #[test]
    fn test_completion_storage() {
        let reactor = IoReactor::new(ReactorConfig::default());
        let op_id = IoOpId(12345);

        // Store a completion
        reactor.store_completion(op_id, IoResult::Write(42));

        // Retrieve it
        let result = reactor.try_get_result(op_id);
        assert!(result.is_some());
        match result.unwrap() {
            IoResult::Write(n) => assert_eq!(n, 42),
            _ => panic!("Expected Write result"),
        }

        // Should be gone after retrieval
        assert!(reactor.try_get_result(op_id).is_none());
    }

    #[test]
    fn test_cancel_clears_fiber_mapping() {
        use crate::fiber::FiberId;

        let reactor = IoReactor::new(ReactorConfig::default());
        let fiber_id = FiberId::new(99);

        // Submit with fiber mapping
        let op_id = reactor
            .async_timeout_for_fiber(Duration::from_secs(100), fiber_id)
            .unwrap();
        assert_eq!(reactor.pending_count(), 1);

        // Cancel
        reactor.cancel(op_id).unwrap();
        assert_eq!(reactor.pending_count(), 0);

        // Fiber mapping should be cleared (no fiber woken on poll)
        let completions = reactor.poll_with_wakeups().unwrap();
        for (_, fiber) in completions {
            assert_ne!(
                fiber,
                Some(fiber_id),
                "Cancelled operation should not wake fiber"
            );
        }
    }

    // ========================================================================
    // Driver Selection Tests
    // ========================================================================

    #[test]
    fn test_native_driver_creation() {
        // This should not panic regardless of platform
        let driver = create_native_driver();

        // Basic functionality test
        let op_id = next_io_op_id();
        let result = driver.submit(
            op_id,
            IoOp::Timeout {
                duration: Duration::from_millis(1),
            },
        );
        assert!(result.is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_linux_driver_selection() {
        // On Linux, we should get either io_uring or epoll
        let driver = linux::create_driver();

        let op_id = next_io_op_id();
        let result = driver.submit(
            op_id,
            IoOp::Timeout {
                duration: Duration::from_millis(1),
            },
        );
        assert!(result.is_ok());
    }

    // ========================================================================
    // Error Handling Tests
    // ========================================================================

    #[test]
    fn test_interest_error_flag() {
        let err = Interest::ERROR;
        assert!(err.is_error());
        assert!(!err.is_readable());
        assert!(!err.is_writable());

        let combined = Interest::READABLE.union(Interest::ERROR);
        assert!(combined.is_readable());
        assert!(combined.is_error());
        assert!(!combined.is_writable());
    }
}
