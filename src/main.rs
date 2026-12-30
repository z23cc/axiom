/// On macOS, `build.rs` gives the main thread its stack. Linux lets it grow up to this limit.
#[cfg(target_os = "linux")]
fn raise_stack_limit() {
    #[repr(C)]
    struct Limit {
        soft: u64,
        hard: u64,
    }
    extern "C" {
        fn getrlimit(resource: i32, limit: *mut Limit) -> i32;
        fn setrlimit(resource: i32, limit: *const Limit) -> i32;
    }
    const RLIMIT_STACK: i32 = 3;
    let mut limit = Limit { soft: 0, hard: 0 };
    let wanted = axiom::parser::STACK_SIZE as u64;
    // SAFETY: both calls get a valid limit.
    unsafe {
        if getrlimit(RLIMIT_STACK, &mut limit) == 0 && limit.soft < wanted {
            limit.soft = wanted.min(limit.hard);
            setrlimit(RLIMIT_STACK, &limit);
        }
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    raise_stack_limit();
    axiom::cli::run();
}
