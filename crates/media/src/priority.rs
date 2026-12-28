/// Lets other work go first on this thread and on the threads it starts afterwards.
pub fn lower_priority(increment: i32) {
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn nice(increment: i32) -> i32;
        }
        // SAFETY: `nice` takes a number and changes only the priority of the calling thread.
        unsafe { nice(increment) };
    }
    // shortcut: elsewhere the work keeps the usual priority; use the system call of each if a
    // background job is felt there.
    #[cfg(not(target_os = "linux"))]
    let _ = increment;
}
