//! Denormal floats (tiny values left in filter and echo tails after a long
//! silence) can make the math many times slower, so the audio crackles or an
//! export crawls. Setting the CPU to flush them to zero fixes that for the
//! calling thread.

/// Makes this thread's CPU treat denormal floats as zero. Cheap, so the
/// audio callback simply calls it every time; export calls it once.
#[inline]
pub fn flush_to_zero() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        // MXCSR: FTZ (bit 15) and DAZ (bit 6)
        let mut csr: u32 = 0;
        std::arch::asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack));
        let want = csr | 0x8040;
        if want != csr {
            std::arch::asm!("ldmxcsr [{}]", in(reg) &want, options(nostack));
        }
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        // FPCR.FZ (bit 24)
        let fpcr: u64;
        std::arch::asm!("mrs {}, fpcr", out(reg) fpcr, options(nomem, nostack));
        if fpcr & (1 << 24) == 0 {
            std::arch::asm!("msr fpcr, {}", in(reg) fpcr | (1 << 24), options(nomem, nostack));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn denormals_become_zero_after_the_call() {
        std::thread::spawn(|| {
            super::flush_to_zero();
            let tiny = std::hint::black_box(f32::MIN_POSITIVE);
            let d = std::hint::black_box(tiny / 4.0);
            assert_eq!(d, 0.0);
        })
        .join()
        .unwrap();
    }
}
