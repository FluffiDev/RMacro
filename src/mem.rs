//! glibc allocator tuning. glibc gives every thread that allocates its own malloc
//! arena and keeps freed memory cached; for a mostly idle app it is better to share
//! a single arena and hand freed memory back to the OS.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn configure_allocator() {
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
}

/// Returns freed heap memory to the OS (e.g. after a large recording is cleared).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn release_free_memory() {
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn configure_allocator() {}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn release_free_memory() {}
