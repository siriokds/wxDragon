// Application lifecycle wrapper
// Currently, the main application logic is driven by the C wxd_Main function.
// This module might later contain wrappers for App-specific functions if needed.

use std::cell::RefCell;
use std::collections::VecDeque;
#[cfg(target_os = "macos")]
use std::ffi::c_int;
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use wxdragon_sys as ffi; // Import Window and WxWidget trait

type Callback = Box<dyn FnOnce() + Send + 'static>;

// Queue for storing callbacks to be executed on the main thread
static MAIN_THREAD_QUEUE: Mutex<VecDeque<Callback>> = Mutex::new(VecDeque::new());

// Set while a wxWidgets pending event that drains the queue is waiting to be handled, so
// a burst of `call_after` calls posts one event rather than one each.
static DRAIN_SCHEDULED: AtomicBool = AtomicBool::new(false);

// wxWidgets keeps process-global application state, so tests must not enter
// separate GUI event loops at the same time.
#[cfg(test)]
pub(crate) static GUI_TEST_LOCK: Mutex<()> = Mutex::new(());

// Callbacks run outside the lock, so a poisoned queue is still consistent.
fn main_thread_queue() -> MutexGuard<'static, VecDeque<Callback>> {
    MAIN_THREAD_QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks the event loop to drain the queue, unless it has already been asked.
fn schedule_drain() {
    if !DRAIN_SCHEDULED.swap(true, Ordering::SeqCst) && !unsafe { ffi::wxd_App_ScheduleCallbacks() } {
        // There is no application yet. Its first idle event drains the queue instead.
        DRAIN_SCHEDULED.store(false, Ordering::SeqCst);
    }
}

/// Schedules a callback to be executed on the main thread.
///
/// This is useful when you need to update UI elements from a background thread. It may be
/// called from any thread, including the main thread.
///
/// The callback is posted to the event loop like `wxEvtHandler::CallAfter`: it wakes a
/// sleeping loop, runs before idle events, and also runs inside a modal dialog's loop.
/// Callbacks run in the order they were queued. One queued before the application exists
/// runs once the event loop starts, and one still queued when the loop exits never runs.
///
/// Widgets are not `Send`: a callback sent from a background thread carries
/// one in a [`MainThread`](crate::MainThread) and opens it when it runs (on the
/// main thread). From the main thread itself, [`call_after_local`] takes the
/// widget as it is.
///
/// # Example
/// ```rust,no_run
/// use wxdragon::prelude::*;
///
/// # fn example(my_label: StaticText) {
/// let my_label = MainThread::new(my_label);
/// std::thread::spawn(move || {
///     wxdragon::call_after(move || {
///         // Update UI elements here
///         my_label.get().set_label("Updated from background thread");
///     });
/// });
/// # }
/// ```
pub fn call_after<F>(callback: F)
where
    F: FnOnce() + Send + 'static,
{
    main_thread_queue().push_back(Box::new(callback));
    schedule_drain();
}

thread_local! {
    // Callbacks queued from the main thread by `call_after_local`: they may hold
    // non-`Send` values (window handles, `Rc`), so they never leave this thread.
    static LOCAL_QUEUE: RefCell<VecDeque<Box<dyn FnOnce() + 'static>>> = RefCell::new(VecDeque::new());
}

/// Schedules a callback to run later on the main thread, from the main thread.
///
/// Like `wxEvtHandler::CallAfter`: the callback runs on a later event loop
/// iteration, after the current event handler has returned, and is woken up the
/// same way as [`call_after`]. Unlike [`call_after`], it accepts non-`Send`
/// captures (window handles, `Rc`), so it must be called on the main thread;
/// callbacks queued from another thread are never run.
pub fn call_after_local<F>(callback: F)
where
    F: FnOnce() + 'static,
{
    LOCAL_QUEUE.with(|queue| queue.borrow_mut().push_back(Box::new(callback)));
    schedule_drain();
}

/// Processes pending callbacks queued via `call_after`.
///
/// This function is called automatically by the event loop.
/// You do not need to call this function manually.
///
/// Returns true if any callbacks were processed, false if the queue was empty.
pub fn process_main_thread_queue() -> bool {
    // If a callback panics, the ones behind it still need a drain.
    struct RescheduleOnPanic;
    impl Drop for RescheduleOnPanic {
        fn drop(&mut self) {
            let local_pending = LOCAL_QUEUE.with(|queue| !queue.borrow().is_empty());
            if std::thread::panicking() && (local_pending || !main_thread_queue().is_empty()) {
                schedule_drain();
            }
        }
    }

    // Cleared before looking at the queue, so a callback pushed from now on either is
    // seen below or posts a new drain.
    DRAIN_SCHEDULED.store(false, Ordering::SeqCst);

    // Only the callbacks queued so far run now. Ones they queue themselves wait for the
    // next drain, so a callback that keeps re-queueing itself can't hold up other events.
    // The ones of `call_after_local` first, then those of `call_after`.
    let local = LOCAL_QUEUE.with(|queue| queue.borrow().len());
    let pending = main_thread_queue().len();
    let _reschedule = RescheduleOnPanic;
    for _ in 0..local {
        // Popped one at a time: a callback that runs a nested event loop (a modal
        // dialog) leaves the others queued, and the nested loop's drains run them.
        let callback = LOCAL_QUEUE.with(|queue| queue.borrow_mut().pop_front());
        let Some(callback) = callback else { break };
        callback();
    }
    for _ in 0..pending {
        // Popped one at a time, with the lock released while it runs: a callback may queue
        // more, or run a nested event loop that drains the rest.
        let callback = main_thread_queue().pop_front();
        let Some(callback) = callback else { break };
        callback();
    }

    local + pending > 0
}

// This function is called from C++ to process pending callbacks
// Returns 1 if callbacks were processed, 0 if not
#[unsafe(no_mangle)]
pub extern "C" fn process_rust_callbacks() -> i32 {
    crate::utils::guard_ffi_callback("process_rust_callbacks", 0, || {
        if process_main_thread_queue() {
            1 // Callbacks were processed
        } else {
            0 // No callbacks processed
        }
    })
}

// Function to manually trigger callback processing (useful for tests)
pub fn process_callbacks() {
    unsafe {
        ffi::wxd_App_ProcessCallbacks();
    }
}

/// Application handle for setting up app-level event handlers
///
/// This handle is passed to the closure in `wxdragon::main()` and provides
/// methods for registering application-level event handlers, including
/// macOS-specific events.
///
/// # Example
/// ```rust,no_run
/// use wxdragon::prelude::*;
///
/// wxdragon::main(|app| {
///     // Use app to register event handlers
///     app.on_open_files(|files| {
///         println!("Files opened: {:?}", files);
///     });
///
///     let frame = Frame::builder()
///         .with_title("My App")
///         .build();
///     frame.show(true);
/// })
/// .unwrap();
/// ```
#[derive(Clone, Copy)]
pub struct App {
    handle: *mut ffi::wxd_App_t,
}

impl App {
    pub(crate) fn new() -> Option<Self> {
        let handle = unsafe { ffi::wxd_GetApp() };
        if handle.is_null() { None } else { Some(App { handle }) }
    }

    /// Sets the application's top-level window.
    pub fn set_top_window<W>(&self, window: &W)
    where
        W: crate::window::WxWidget + ?Sized,
    {
        if !self.handle.is_null() {
            unsafe {
                ffi::wxd_App_SetTopWindow(self.handle, window.handle_ptr());
            }
        }
    }

    /// Returns the current top-level window if one is set.
    pub fn get_top_window(&self) -> Option<crate::window::Window> {
        if self.handle.is_null() {
            return None;
        }
        let top = unsafe { ffi::wxd_App_GetTopWindow(self.handle) };
        if top.is_null() {
            None
        } else {
            Some(unsafe { crate::window::Window::from_ptr(top) })
        }
    }

    /// Returns true while the main loop is currently running.
    pub fn is_main_loop_running(&self) -> bool {
        if self.handle.is_null() {
            return false;
        }
        unsafe { ffi::wxd_App_IsMainLoopRunning(self.handle) }
    }

    /// Binds a handler to the menu commands that reach the application: on macOS those of the
    /// common menu bar (`MenuBar::osx_set_common`) when no window owns it (e.g. a bar detached with
    /// `Frame::detach_menu_bar`), which wx sends to the app instead of a window.
    pub fn on_menu<F>(&self, handler: F)
    where
        F: FnMut(crate::event::Event) + 'static,
    {
        <Self as crate::event::WxEvtHandler>::bind_internal(self, crate::event::EventType::MENU, handler);
    }

    /// Exits the main event loop at the next safe point.
    pub fn exit_main_loop(&self) {
        if !self.handle.is_null() {
            unsafe { ffi::wxd_App_ExitMainLoop(self.handle) };
        }
    }

    /// Controls whether deleting the last frame exits the app.
    pub fn set_exit_on_frame_delete(&self, exit_on_frame_delete: bool) {
        if !self.handle.is_null() {
            unsafe { ffi::wxd_App_SetExitOnFrameDelete(self.handle, exit_on_frame_delete) };
        }
    }

    /// Returns whether deleting the last frame exits the app.
    pub fn get_exit_on_frame_delete(&self) -> bool {
        if self.handle.is_null() {
            return true;
        }
        unsafe { ffi::wxd_App_GetExitOnFrameDelete(self.handle) }
    }

    /// Sets the internal application name used by wxWidgets.
    pub fn set_app_name(&self, name: &str) -> bool {
        let c_name = match CString::new(name) {
            Ok(v) => v,
            Err(_) => return false,
        };
        if !self.handle.is_null() {
            unsafe { ffi::wxd_App_SetAppName(self.handle, c_name.as_ptr()) };
        }
        true
    }

    /// Gets the internal application name used by wxWidgets.
    pub fn get_app_name(&self) -> String {
        if self.handle.is_null() {
            return String::new();
        }
        get_app_string(self.handle, ffi::wxd_App_GetAppName).unwrap_or_default()
    }

    /// Sets the user-facing application display name.
    pub fn set_app_display_name(&self, name: &str) -> bool {
        let c_name = match CString::new(name) {
            Ok(v) => v,
            Err(_) => return false,
        };
        if !self.handle.is_null() {
            unsafe { ffi::wxd_App_SetAppDisplayName(self.handle, c_name.as_ptr()) };
        }
        true
    }

    /// Gets the user-facing application display name.
    pub fn get_app_display_name(&self) -> String {
        if self.handle.is_null() {
            return String::new();
        }
        get_app_string(self.handle, ffi::wxd_App_GetAppDisplayName).unwrap_or_default()
    }

    /// Sets the vendor name used for config paths and metadata.
    pub fn set_vendor_name(&self, name: &str) -> bool {
        let c_name = match CString::new(name) {
            Ok(v) => v,
            Err(_) => return false,
        };
        if !self.handle.is_null() {
            unsafe { ffi::wxd_App_SetVendorName(self.handle, c_name.as_ptr()) };
        }
        true
    }

    /// Gets the vendor name used for config paths and metadata.
    pub fn get_vendor_name(&self) -> String {
        if self.handle.is_null() {
            return String::new();
        }
        get_app_string(self.handle, ffi::wxd_App_GetVendorName).unwrap_or_default()
    }

    /// Sets the user-facing vendor display name.
    pub fn set_vendor_display_name(&self, name: &str) -> bool {
        let c_name = match CString::new(name) {
            Ok(v) => v,
            Err(_) => return false,
        };
        if !self.handle.is_null() {
            unsafe { ffi::wxd_App_SetVendorDisplayName(self.handle, c_name.as_ptr()) };
        }
        true
    }

    /// Gets the user-facing vendor display name.
    pub fn get_vendor_display_name(&self) -> String {
        if self.handle.is_null() {
            return String::new();
        }
        get_app_string(self.handle, ffi::wxd_App_GetVendorDisplayName).unwrap_or_default()
    }
}

fn get_app_string(
    app: *mut ffi::wxd_App_t,
    getter: unsafe extern "C" fn(*const ffi::wxd_App_t, *mut c_char, usize) -> i32,
) -> Option<String> {
    let len = unsafe { getter(app as *const ffi::wxd_App_t, std::ptr::null_mut(), 0) };
    if len < 0 {
        return None;
    }

    let mut buf = vec![0u8; len as usize + 1];
    unsafe {
        getter(app as *const ffi::wxd_App_t, buf.as_mut_ptr() as *mut c_char, buf.len());
    }
    Some(
        unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
            .to_string_lossy()
            .to_string(),
    )
}

/// Sets the application's top window.
///
/// This is necessary for the main event loop to run correctly.
/// Call this after creating your main Frame.
pub fn set_top_window<W>(window: &W)
where
    W: crate::window::WxWidget + ?Sized,
{
    if let Some(app) = App::new() {
        app.set_top_window(window);
    }
}

/// Activates the application, bringing it in front of all other apps (macOS only).
///
/// Call this when showing a previously-hidden window in response to a dock click
/// so the app becomes the frontmost application.
#[cfg(target_os = "macos")]
pub fn activate_app() {
    use crate::window::wxd_App_ActivateMac;
    unsafe { wxd_App_ActivateMac() };
}

/// Wakes up the application's idle event loop.
///
/// This function forces the application to process pending idle events
/// and wakes up the event loop from a sleep state.
pub fn wake_up_idle() {
    unsafe { ffi::wxd_WakeUpIdle() };
}

/// How many modal dialogs are open right now.
///
/// wxWidgets counts every modal dialog it shows, native ones included (message,
/// file, directory, colour and font dialogs); dialogs a program opens outside
/// wxWidgets are not counted.
///
/// Callbacks queued with [`call_after`] and [`call_after_local`] also run inside
/// a modal dialog's event loop: one that would open a window of its own can check
/// this and wait for the dialog to close.
pub fn open_modal_count() -> usize {
    usize::try_from(unsafe { ffi::wxd_App_GetOpenModalCount() }).unwrap_or(0)
}

/// The event loop running right now, as an opaque identity (0: none).
///
/// A modal dialog is counted by [`open_modal_count`] as soon as `ShowModal` starts, before its
/// event loop runs; ending it in between fails ("Use ScheduleExit() on not running loop"). Its loop
/// is really running once this differs from the value read just before `show_modal`.
pub fn active_event_loop() -> usize {
    unsafe { ffi::wxd_EventLoop_GetActive() as usize }
}

thread_local! {
    static MODAL_HANDLER: std::cell::RefCell<Option<std::rc::Rc<dyn Fn(usize)>>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "C" fn modal_trampoline(open: c_int) {
    let handler = MODAL_HANDLER.with(|h| h.borrow().clone());
    if let Some(handler) = handler {
        // A panic must not cross into C++.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(usize::try_from(open).unwrap_or(0))));
    }
}

/// `handler` runs whenever a modal dialog opens or closes (any: `show_modal`, message boxes, file
/// dialogs; `wxModalDialogHook`), with the number of modal dialogs open from then on (inside the
/// call [`open_modal_count`] may still give the number before). Main thread only; a later call
/// replaces the handler.
pub fn set_modal_handler(handler: impl Fn(usize) + 'static) {
    MODAL_HANDLER.with(|h| *h.borrow_mut() = Some(std::rc::Rc::new(handler)));
    unsafe { ffi::wxd_App_SetModalCallback(Some(modal_trampoline)) };
}

/// A failed wxWidgets debug check (`wxASSERT`, `wxCHECK`).
#[derive(Debug, Clone)]
pub struct AssertFailure {
    pub file: String,
    pub line: i32,
    pub func: String,
    pub cond: String,
    pub msg: String,
}

static ASSERT_HANDLER: std::sync::OnceLock<Box<dyn Fn(&AssertFailure) + Send + Sync>> = std::sync::OnceLock::new();

unsafe extern "C" fn assert_trampoline(file: *const c_char, line: c_int, func: *const c_char, cond: *const c_char, msg: *const c_char) {
    let text = |p: *const c_char| if p.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned() };
    let failure = AssertFailure { file: text(file), line, func: text(func), cond: text(cond), msg: text(msg) };
    if let Some(handler) = ASSERT_HANDLER.get() {
        // A panic must not cross into C++.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(&failure)));
    }
}

/// A failed wxWidgets debug check on purpose, to test the handling set with [`set_assert_handler`].
pub fn fail_debug_check(msg: &str) {
    let msg = CString::new(msg).unwrap_or_default();
    unsafe { ffi::wxd_App_FailDebugCheck(msg.as_ptr()) };
}

/// Failed wxWidgets debug checks go to `handler` instead of the assert dialog (which waits for a
/// click and blocks unattended runs). Once per process; later calls are ignored.
pub fn set_assert_handler(handler: impl Fn(&AssertFailure) + Send + Sync + 'static) {
    if ASSERT_HANDLER.set(Box::new(handler)).is_ok() {
        unsafe { ffi::wxd_App_SetAssertCallback(Some(assert_trampoline)) };
    }
}

/// Returns `true` when called on the thread that runs the wxWidgets event loop.
///
/// Widgets may only be touched from that thread. Code that can run on either, such as a
/// helper that hands work to the GUI thread with [`call_after`] and waits for the result,
/// can check this first and run the work directly when already on the GUI thread, where
/// waiting would deadlock.
pub fn is_main_thread() -> bool {
    unsafe { ffi::wxd_IsMainThread() }
}

/// Gets the current wxWidgets app instance.
pub fn get_app_instance() -> Option<App> {
    App::new()
}

/// Gets the current application instance for appearance operations.
///
/// This provides a convenient way to access appearance-related functions
/// without having to import the appearance module.
///
/// # Returns
/// `Some(App)` if an application instance exists, `None` otherwise.
///
/// # Example
/// ```no_run
/// use wxdragon::prelude::*;
///
/// wxdragon::main(|_| {
///     // Enable dark mode support
///     if let Some(app) = wxdragon::app::get_app() {
///         app.set_appearance(Appearance::System);
///     }
///
///     let frame = Frame::builder()
///         .with_title("Dark Mode App")
///         .build();
///     frame.show(true);
/// })
/// .unwrap();
/// ```
pub fn get_app() -> Option<crate::appearance::App> {
    crate::appearance::get_app()
}

/// Sets the application appearance mode.
///
/// This is a convenience function that gets the app and sets its appearance.
/// On Windows, calling this with `Appearance::System` enables dark mode
/// support when the system is using a dark theme.
///
/// # Arguments
/// * `appearance` - The appearance mode to set
///
/// # Returns
/// * `AppearanceResult::Ok` - The appearance was set successfully
/// * `AppearanceResult::Failure` - Failed to set appearance (not supported)
/// * `AppearanceResult::CannotChange` - Cannot change at this time (windows exist)
///
/// # Example
/// ```no_run
/// use wxdragon::prelude::*;
///
/// wxdragon::main(|_| {
///     // Enable system appearance following (including dark mode on Windows)
///     match wxdragon::app::set_appearance(Appearance::System) {
///         AppearanceResult::Ok => println!("Dark mode support enabled"),
///         AppearanceResult::Failure => println!("Dark mode not supported"),
///         AppearanceResult::CannotChange => println!("Cannot change appearance now"),
///     }
///
///     let frame = Frame::builder()
///         .with_title("My App")
///         .build();
///     frame.show(true);
/// })
/// .unwrap();
/// ```
pub fn set_appearance(appearance: crate::appearance::Appearance) -> crate::appearance::AppearanceResult {
    use crate::appearance::AppAppearance;

    if let Some(app) = get_app() {
        app.set_appearance(appearance)
    } else {
        crate::appearance::AppearanceResult::Failure
    }
}

impl crate::event::WxEvtHandler for App {
    unsafe fn get_event_handler_ptr(&self) -> *mut ffi::wxd_EvtHandler_t {
        self.handle.cast()
    }
}

impl crate::event::WindowEvents for App {}

// Implement AppEvents trait for App
impl crate::event::AppEvents for App {
    fn on_open_files<F>(&self, callback: F)
    where
        F: Fn(Vec<String>) + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let callback = Box::new(callback);
            let user_data = Box::into_raw(callback) as *mut c_void;

            unsafe {
                ffi::wxd_App_AddMacOpenFilesHandler(
                    self.handle,
                    Some(mac_open_files_trampoline::<F>),
                    Some(mac_handler_drop::<F>),
                    user_data,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback; // Suppress unused warning
        }
    }

    fn on_open_url<F>(&self, callback: F)
    where
        F: Fn(String) + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let callback = Box::new(callback);
            let user_data = Box::into_raw(callback) as *mut c_void;

            unsafe {
                ffi::wxd_App_AddMacOpenURLHandler(
                    self.handle,
                    Some(mac_open_url_trampoline::<F>),
                    Some(mac_handler_drop::<F>),
                    user_data,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
        }
    }

    fn on_new_file<F>(&self, callback: F)
    where
        F: Fn() + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let callback = Box::new(callback);
            let user_data = Box::into_raw(callback) as *mut c_void;

            unsafe {
                ffi::wxd_App_AddMacNewFileHandler(
                    self.handle,
                    Some(mac_new_file_trampoline::<F>),
                    Some(mac_handler_drop::<F>),
                    user_data,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
        }
    }

    fn on_reopen_app<F>(&self, callback: F)
    where
        F: Fn() + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let callback = Box::new(callback);
            let user_data = Box::into_raw(callback) as *mut c_void;

            unsafe {
                ffi::wxd_App_AddMacReopenAppHandler(
                    self.handle,
                    Some(mac_reopen_app_trampoline::<F>),
                    Some(mac_handler_drop::<F>),
                    user_data,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
        }
    }

    fn on_print_files<F>(&self, callback: F)
    where
        F: Fn(Vec<String>) + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let callback = Box::new(callback);
            let user_data = Box::into_raw(callback) as *mut c_void;

            unsafe {
                ffi::wxd_App_AddMacPrintFilesHandler(
                    self.handle,
                    Some(mac_print_files_trampoline::<F>),
                    Some(mac_handler_drop::<F>),
                    user_data,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
        }
    }

    fn on_should_terminate<F>(&self, callback: F)
    where
        F: Fn() -> bool + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let callback = Box::new(callback);
            let user_data = Box::into_raw(callback) as *mut c_void;

            unsafe {
                ffi::wxd_App_AddMacShouldTerminateHandler(
                    self.handle,
                    Some(mac_should_terminate_trampoline::<F>),
                    Some(mac_handler_drop::<F>),
                    user_data,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
        }
    }

    fn on_will_terminate<F>(&self, callback: F)
    where
        F: Fn() + Send + 'static,
    {
        #[cfg(target_os = "macos")]
        {
            let callback = Box::new(callback);
            let user_data = Box::into_raw(callback) as *mut c_void;

            unsafe {
                ffi::wxd_App_AddMacWillTerminateHandler(
                    self.handle,
                    Some(mac_will_terminate_trampoline::<F>),
                    Some(mac_handler_drop::<F>),
                    user_data,
                )
            };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
        }
    }
}

// Trampoline functions for macOS
/// Frees a macOS handler closure. C++ calls this when the app is destroyed, or right away
/// if the handler could not be registered.
#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_handler_drop<F>(user_data: *mut c_void) {
    crate::utils::guard_ffi_callback("mac_handler_drop", (), || {
        if !user_data.is_null() {
            let _ = unsafe { Box::from_raw(user_data as *mut F) };
        }
    })
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_open_files_trampoline<F>(user_data: *mut c_void, files: *mut *const c_char, count: c_int)
where
    F: Fn(Vec<String>) + Send + 'static,
{
    crate::utils::guard_ffi_callback("mac_open_files_trampoline", (), || {
        if user_data.is_null() || files.is_null() {
            return;
        }

        let callback = unsafe { &*(user_data as *const F) };

        let mut file_list = Vec::new();
        for i in 0..count as isize {
            let file_ptr = unsafe { *files.offset(i) };
            if !file_ptr.is_null()
                && let Ok(file_str) = unsafe { CStr::from_ptr(file_ptr) }.to_str()
            {
                file_list.push(file_str.to_string());
            }
        }

        callback(file_list);
    })
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_open_url_trampoline<F>(user_data: *mut c_void, url: *const c_char)
where
    F: Fn(String) + Send + 'static,
{
    crate::utils::guard_ffi_callback("mac_open_url_trampoline", (), || {
        if user_data.is_null() || url.is_null() {
            return;
        }

        let callback = unsafe { &*(user_data as *const F) };
        if let Ok(url_str) = unsafe { CStr::from_ptr(url) }.to_str() {
            callback(url_str.to_string());
        }
    })
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_new_file_trampoline<F>(user_data: *mut c_void)
where
    F: Fn() + Send + 'static,
{
    crate::utils::guard_ffi_callback("mac_new_file_trampoline", (), || {
        if user_data.is_null() {
            return;
        }

        let callback = unsafe { &*(user_data as *const F) };
        callback();
    })
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_reopen_app_trampoline<F>(user_data: *mut c_void)
where
    F: Fn() + Send + 'static,
{
    crate::utils::guard_ffi_callback("mac_reopen_app_trampoline", (), || {
        if user_data.is_null() {
            return;
        }

        let callback = unsafe { &*(user_data as *const F) };
        callback();
    })
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_print_files_trampoline<F>(user_data: *mut c_void, files: *mut *const c_char, count: c_int)
where
    F: Fn(Vec<String>) + Send + 'static,
{
    crate::utils::guard_ffi_callback("mac_print_files_trampoline", (), || {
        if user_data.is_null() || files.is_null() {
            return;
        }

        let callback = unsafe { &*(user_data as *const F) };

        let mut file_list = Vec::new();
        for i in 0..count as isize {
            let file_ptr = unsafe { *files.offset(i) };
            if !file_ptr.is_null()
                && let Ok(file_str) = unsafe { CStr::from_ptr(file_ptr) }.to_str()
            {
                file_list.push(file_str.to_string());
            }
        }

        callback(file_list);
    })
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_should_terminate_trampoline<F>(user_data: *mut c_void) -> bool
where
    F: Fn() -> bool + Send + 'static,
{
    crate::utils::guard_ffi_callback("mac_should_terminate_trampoline", true, || {
        if user_data.is_null() {
            return true;
        }

        let callback = unsafe { &*(user_data as *const F) };
        callback()
    })
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn mac_will_terminate_trampoline<F>(user_data: *mut c_void)
where
    F: Fn() + Send + 'static,
{
    crate::utils::guard_ffi_callback("mac_will_terminate_trampoline", (), || {
        if user_data.is_null() {
            return;
        }

        let callback = unsafe { &*(user_data as *const F) };
        callback();
    })
}

/// Runs the wxWidgets application main loop, providing a safe entry point.
///
/// This function initializes wxWidgets and starts the event loop. It takes a closure
/// `on_init` that will be called once after basic initialization but before the
/// main event loop begins.
///
/// # Panics
/// Panics if initialization fails or if the program name cannot be converted to a CString.
///
/// # Example
/// ```no_run
/// use wxdragon::prelude::*;
///
/// wxdragon::main(|app| {
///     // app is the App handle for registering event handlers
///     app.on_open_files(|files| {
///         println!("Files: {:?}", files);
///     });
///
///     let frame = Frame::builder()
///         .with_title("My App")
///         .build();
///     frame.show(true);
///
///     // No need to preserve the frame - wxWidgets manages it
/// })
/// .unwrap();
/// ```
pub fn main<F>(on_init: F) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(App) + 'static,
{
    // A drain posted to an earlier application that exited before handling it is gone.
    DRAIN_SCHEDULED.store(false, Ordering::SeqCst);

    // Prepare arguments for wxd_Main from real command line
    // We collect all args (including program name), convert to CString, build a null-terminated argv.
    let exit_code = unsafe {
        // Prepare payload for the C trampoline. We keep ownership on Rust side and
        // only take() the Option in the trampoline. After wxd_Main returns, we
        // reclaim and drop the Box to avoid leaks even if OnInit wasn't called.
        let payload = Box::new(OnInitPayload {
            cb: Some(Box::new(on_init)),
        });
        let user_data_ptr = Box::into_raw(payload) as *mut c_void;

        // Forward all OS arguments to wxWidgets; our App overrides accept any params safely.
        let args: Vec<CString> = std::env::args_os()
            .map(|os| {
                // Preserve content best-effort: use lossy UTF-8; wxWidgets on Windows supports wide args internally
                let s = os.to_string_lossy();
                CString::new(s.as_bytes()).unwrap_or_else(|_| CString::new("").unwrap())
            })
            .collect();

        let _owned_prog: Option<CString>;
        let mut raw_args: Vec<*mut c_char> = if args.is_empty() {
            let pn = CString::new("wxRustApp").expect("CString for app name");
            let ptr = pn.as_ptr() as *mut c_char;
            // Note: keep `pn` alive until function end by binding it (drops after wxd_Main).
            _owned_prog = Some(pn);
            vec![ptr]
        } else {
            args.iter().map(|c| c.as_ptr() as *mut c_char).collect()
        };
        // Append null terminator as argv[argc] expected by some consumers
        raw_args.push(std::ptr::null_mut());

        let argc: i32 = (raw_args.len() as i32) - 1; // exclude trailing null
        let argv_ptr = raw_args.as_mut_ptr();

        // Call the C entry point, passing the trampoline and the closure data
        let code = ffi::wxd_Main(argc, argv_ptr, Some(on_init_trampoline), user_data_ptr);

        // Reclaim and drop the payload Box to free memory in all cases.
        // If the trampoline ran, cb was taken() and executed (now None).
        // If it didn't, dropping here frees the closure too.
        let _ = Box::from_raw(user_data_ptr as *mut OnInitPayload);

        code
    };

    if exit_code != 0 {
        return Err(format!("Application exited with code: {exit_code}").into());
    }

    Ok(())
}

struct OnInitPayload {
    cb: Option<Box<dyn FnOnce(App)>>,
}

// Trampoline function to call the Rust closure from C
unsafe extern "C" fn on_init_trampoline(user_data: *mut c_void) -> bool {
    if user_data.is_null() {
        return false;
    }

    // Borrow the payload and take the callback out.
    let payload = unsafe { &mut *(user_data as *mut OnInitPayload) };
    let Some(cb) = payload.cb.take() else {
        return false;
    };

    // Create App instance to pass to the callback
    let app = match App::new() {
        Some(app) => app,
        None => {
            log::error!("Failed to get app instance");
            return false;
        }
    };

    // Call the closure with the App instance, catching potential panics
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(app)));

    // Process the result
    match result {
        Ok(_) => true, // Always return success if no panic occurred
        Err(_) => {
            log::error!("Panic caught in Rust AppOnInit callback!");
            false // Indicate failure on panic
        }
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use std::cell::Cell;
    use std::panic::catch_unwind;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Runs the queue until it is empty, as idle does, whatever a callback does.
    fn drain() {
        for _ in 0..20 {
            if !catch_unwind(process_main_thread_queue).unwrap_or(true) {
                return;
            }
        }
    }

    /// A callback that panics must not take down the others queued with it.
    #[test]
    fn a_panicking_local_callback_does_not_lose_the_others() {
        let _gui_test = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ran = Rc::new(Cell::new(0));
        for n in 0..3 {
            let ran = ran.clone();
            call_after_local(Box::new(move || {
                if n == 1 {
                    panic!("the second callback fails");
                }
                ran.set(ran.get() + 1);
            }));
        }
        drain();
        assert_eq!(ran.get(), 2);
    }

    /// The same for callbacks sent from other threads.
    #[test]
    fn a_panicking_callback_from_a_thread_does_not_lose_the_others() {
        let _gui_test = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ran = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for n in 0..3 {
                    let ran = ran.clone();
                    call_after(Box::new(move || {
                        if n == 1 {
                            panic!("the second callback fails");
                        }
                        ran.fetch_add(1, Ordering::SeqCst);
                    }));
                }
            });
        });
        drain();
        assert_eq!(ran.load(Ordering::SeqCst), 2);
    }
}
