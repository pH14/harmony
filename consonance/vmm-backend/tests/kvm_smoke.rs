// SPDX-License-Identifier: AGPL-3.0-or-later
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use vmm_backend::{
    Backend, BackendError, CommonExit, CpuidEntry, CpuidModel, Exit, ExitCounts, Gpa, KvmBackend,
    MsrFilter, MsrRange, VcpuState, X86Exit, X86Policy,
};

fn logical_endpoint_state(mut state: VcpuState) -> VcpuState {
    state.xsave_restore_bv =
        vmm_backend::logical_xsave_restore_bv(&state.xsave, state.xsave_restore_bv)
            .expect("valid XSAVE state at completed guest endpoint");
    state
}

struct GuestMem {
    ptr: *mut u8,
    layout: std::alloc::Layout,
    len: usize,
}

impl GuestMem {
    fn new(len: usize) -> Self {
        assert_eq!(len % 4096, 0, "guest RAM must be page-sized");
        let layout = std::alloc::Layout::from_size_align(len, 4096).expect("layout");
        // SAFETY: non-zero size, power-of-two align.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "guest RAM alloc failed");
        Self { ptr, layout, len }
    }
    fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `ptr`/`len` came from `alloc_zeroed`; exclusive borrow.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for GuestMem {
    fn drop(&mut self) {
        // SAFETY: `ptr`/`layout` from `alloc_zeroed`; freed once.
        unsafe { std::alloc::dealloc(self.ptr, self.layout) };
    }
}

fn new_backend_or_explain() -> KvmBackend {
    if !std::path::Path::new("/dev/kvm").exists() {
        panic!(
            "/dev/kvm missing — these live tests need Linux x86-64 with KVM. \
             Run on the determinism box: ssh <qualified-host> 'taskset -c 1 cargo test -p vmm-backend \
             --test kvm_smoke -- --ignored --test-threads=1'"
        );
    }
    KvmBackend::new().unwrap_or_else(|e| {
        panic!(
            "KvmBackend::new failed ({e}); these need /dev/kvm + VMX on the determinism box \
             (taskset -c 1), or a GitHub x86 runner with KVM access. Not runnable on macOS."
        )
    })
}

fn long_mode_cpuid() -> CpuidModel {
    CpuidModel {
        entries: vec![CpuidEntry {
            leaf: 0x8000_0001,
            edx: 1 << 29,
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn configure(backend: &mut KvmBackend) {
    backend
        .set_policy(&X86Policy {
            cpuid: long_mode_cpuid(),
            msr_filter: MsrFilter {
                allow_inkernel: vec![MsrRange {
                    base: 0x174,
                    count: 3,
                }],
            },
        })
        .expect("set_policy");
}

fn enter_real_mode_at(backend: &mut KvmBackend, entry: u64) {
    let mut st = backend.save().expect("save for setup");
    st.sregs.cs.base = 0;
    st.sregs.cs.selector = 0;
    st.regs.rip = entry;
    st.regs.rflags = 0x2;
    backend.restore(&st).expect("restore setup state");
}

fn setup_real_mode(backend: &mut KvmBackend, mem: &mut GuestMem, code: &[u8]) {
    // SAFETY: mem is page-aligned, remains allocated until after backend is
    // dropped, and no host slice aliases it while the guest runs.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map_memory");
    configure(backend);
    backend.write_guest(Gpa(0x1000), code).expect("load stub");
    enter_real_mode_at(backend, 0x1000);
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored (see file header)"]
fn rejected_rep_input_retires_uncounted_guest_progress() {
    let mut mem = GuestMem::new(0x10000);
    for (address, entry) in [(0x4000, 0x5003_u64), (0x5000, 0x6003), (0x6000, 0x83)] {
        mem.as_mut_slice()[address..address + 8].copy_from_slice(&entry.to_le_bytes());
    }
    let mut backend = new_backend_or_explain();
    // SAFETY: guest RAM is page-aligned, stays allocated until backend drop, and is not borrowed during guest entry.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map guest RAM");
    configure(&mut backend);
    let code = [
        0x48, 0xbf, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xba, 0xf8, 0x03, 0x00, 0x00,
        0xb9, 0x00, 0x01, 0x00, 0x00, 0xc6, 0x04, 0x25, 0x00, 0x30, 0x00, 0x00, 0xa5, 0xff, 0xc3,
        0xf3, 0x6c, 0xf4,
    ];
    backend.write_guest(Gpa(0x1000), &code).expect("load guest");
    let mut initial = backend.save().expect("save initial CPU");
    initial.sregs.cs.base = 0;
    initial.sregs.cs.selector = 8;
    initial.sregs.cs.l = 1;
    initial.sregs.cs.db = 0;
    initial.sregs.cs.type_ = 11;
    initial.sregs.cs.s = 1;
    initial.sregs.cs.present = 1;
    initial.sregs.cs.limit = u32::MAX;
    initial.sregs.cs.g = 1;
    initial.sregs.cr0 |= (1 << 31) | 1;
    initial.sregs.cr4 |= 1 << 5;
    initial.sregs.cr3 = 0x4000;
    initial.sregs.efer |= (1 << 8) | (1 << 10);
    initial.regs.rip = 0x1000;
    initial.regs.rflags = 2;
    backend.restore(&initial).expect("enter long mode");

    assert!(matches!(
        backend.run(),
        Err(BackendError::Unsupported {
            what: "string/REP port I/O (io.count != 1)"
        })
    ));
    assert_eq!(
        mem.as_mut_slice()[0x3000],
        0xa5,
        "guest ran before decode failed"
    );
    assert_eq!(backend.exit_counts(), ExitCounts::default());
    assert!(matches!(
        backend.save(),
        Err(BackendError::Internal("backend state mutation failed"))
    ));
    assert!(matches!(
        backend.prepare_snapshot(),
        Err(BackendError::Internal("backend state mutation failed"))
    ));
    assert!(matches!(
        backend.restore(&initial),
        Err(BackendError::Internal("backend state mutation failed"))
    ));
    assert!(matches!(
        backend.run(),
        Err(BackendError::Internal("backend state mutation failed"))
    ));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored (see file header)"]
fn serviced_pio_is_exactly_snapshottable_without_guest_execution() {
    for read in [false, true] {
        let code = [
            0xBA,
            0xF8,
            0x03,
            0xB0,
            0x42,
            if read { 0xEC } else { 0xEE },
            0x43,
            0xF4,
        ];
        let mut snapshot = None;
        let mut endpoints = Vec::new();
        for mode in 0..3 {
            let mut mem = GuestMem::new(0x10000);
            let mut backend = new_backend_or_explain();
            setup_real_mode(&mut backend, &mut mem, &code);
            let mut initial = backend.save().expect("initialize instruction witness");
            initial.regs.rbx = 0;
            backend.restore(&initial).expect("reset BX witness");
            if mode == 2 {
                backend
                    .restore(snapshot.as_ref().expect("retired snapshot"))
                    .expect("cold restore");
            } else {
                match backend.run().expect("run to I/O") {
                    Exit::Arch(X86Exit::Io {
                        port: 0x3F8,
                        size: 1,
                        write,
                    }) => {
                        assert_eq!(write, if read { None } else { Some(0x42) });
                    }
                    other => panic!("expected PIO, got {other:?}"),
                }
                assert!(
                    backend
                        .physical_telemetry()
                        .cost(
                            vmm_backend::RunPlatform::KvmX86,
                            vmm_backend::RunPurpose::Guest
                        )
                        .entries
                        > 0
                );
                if read {
                    backend.complete_read(0x77).expect("stage input");
                }
                if mode == 1 {
                    let before = backend.save().expect("pre-retirement state");
                    assert_eq!(before.regs.rbx, 0, "eager completion executes no INC");
                    assert_eq!(
                        before.regs.rip, 0x1006,
                        "serviced PIO has already completed"
                    );
                    assert_eq!(before.regs.rax & 0xff, if read { 0x77 } else { 0x42 });
                    let counts = backend.exit_counts();
                    let physical_before = backend.physical_telemetry();
                    assert_eq!(
                        physical_before
                            .cost(
                                vmm_backend::RunPlatform::KvmX86,
                                vmm_backend::RunPurpose::Completion
                            )
                            .entries,
                        1
                    );
                    backend.retire_pending_completion().expect("retire PIO");
                    let physical_after = backend.physical_telemetry();
                    assert_eq!(
                        physical_after
                            .cost(
                                vmm_backend::RunPlatform::KvmX86,
                                vmm_backend::RunPurpose::Completion
                            )
                            .entries,
                        physical_before
                            .cost(
                                vmm_backend::RunPlatform::KvmX86,
                                vmm_backend::RunPurpose::Completion
                            )
                            .entries
                    );
                    assert_eq!(
                        physical_after.cost(
                            vmm_backend::RunPlatform::KvmX86,
                            vmm_backend::RunPurpose::Guest
                        ),
                        physical_before.cost(
                            vmm_backend::RunPlatform::KvmX86,
                            vmm_backend::RunPurpose::Guest
                        )
                    );
                    let sealed = backend.save().expect("capture completed PIO");
                    assert_eq!(sealed.regs.rip, 0x1006, "stopped before INC BX");
                    assert_eq!(
                        sealed.regs.rbx, before.regs.rbx,
                        "retirement executes no INC"
                    );
                    assert_eq!(sealed.regs.rax & 0xff, if read { 0x77 } else { 0x42 });
                    assert_eq!(
                        backend.exit_counts(),
                        counts,
                        "retirement produces no guest exit"
                    );
                    backend
                        .retire_pending_completion()
                        .expect("repeat retirement is inert");
                    assert_eq!(
                        backend.save().unwrap(),
                        sealed,
                        "capture/retirement is a fixpoint"
                    );
                    assert_eq!(
                        before, sealed,
                        "explicit retirement cannot change a stopped boundary"
                    );
                    snapshot = Some(before);
                }
            }
            assert_eq!(
                backend.run().expect("continue to HLT"),
                Exit::Common(CommonExit::Idle)
            );
            let endpoint = backend.save().expect("endpoint");
            assert_eq!(
                endpoint.regs.rbx, 1,
                "INC executes exactly once on continuation"
            );
            endpoints.push(logical_endpoint_state(endpoint));
        }
        assert_eq!(
            endpoints[0], endpoints[1],
            "uninterrupted equals retire-save-continue"
        );
        assert_eq!(
            endpoints[0], endpoints[2],
            "uninterrupted equals retire-save-close-restore-continue"
        );
    }
}

const MMIO_GPA: u64 = 0xFEE0_0000;
const MMIO_SOURCE_GPA: u64 = 0x3000;
const SCALAR_READ_VALUE: u32 = 0xA1B2_C3D4;
const SCALAR_STORE_VALUE: u32 = 0xD4C3_B2A1;
const ADD_READ_VALUE: u32 = 0x1020_3040;
const ADD_IMMEDIATE: u8 = 5;
const MOVDQU_READ_WORDS: [u64; 2] = [0x8877_6655_4433_2211, 0x1100_FFEE_DDCC_BBAA];
const MOVDQU_STORE_WORDS: [u64; 2] = [0x0123_4567_89AB_CDEF, 0xFEDC_BA98_7654_3210];

#[derive(Clone, Copy, Debug)]
enum MmioOperation {
    ScalarLoad,
    ScalarStore,
    AddDword,
    MovdquLoad,
    MovdquStore,
}

impl MmioOperation {
    fn name(self) -> &'static str {
        match self {
            Self::ScalarLoad => "scalar-load",
            Self::ScalarStore => "scalar-store",
            Self::AddDword => "add-dword",
            Self::MovdquLoad => "movdqu-load",
            Self::MovdquStore => "movdqu-store",
        }
    }
}

fn mmio_guest_code(operation: MmioOperation) -> (Vec<u8>, u64) {
    let mmio_addr = (MMIO_GPA as u32).to_le_bytes();
    let source_addr = (MMIO_SOURCE_GPA as u32).to_le_bytes();
    let mut code = Vec::new();
    match operation {
        MmioOperation::ScalarLoad => {
            code.extend_from_slice(&[0x67, 0x66, 0xA1]);
            code.extend_from_slice(&mmio_addr);
        }
        MmioOperation::ScalarStore => {
            code.extend_from_slice(&[0x66, 0xB8]);
            code.extend_from_slice(&SCALAR_STORE_VALUE.to_le_bytes());
            code.extend_from_slice(&[0x67, 0x66, 0xA3]);
            code.extend_from_slice(&mmio_addr);
        }
        MmioOperation::AddDword => {
            code.extend_from_slice(&[0x67, 0x66, 0x83, 0x05]);
            code.extend_from_slice(&mmio_addr);
            code.push(ADD_IMMEDIATE);
        }
        MmioOperation::MovdquLoad => {
            code.extend_from_slice(&[0x67, 0xF3, 0x0F, 0x6F, 0x05]);
            code.extend_from_slice(&mmio_addr);
        }
        MmioOperation::MovdquStore => {
            code.extend_from_slice(&[0x67, 0xF3, 0x0F, 0x6F, 0x05]);
            code.extend_from_slice(&source_addr);
            code.extend_from_slice(&[0x67, 0xF3, 0x0F, 0x7F, 0x05]);
            code.extend_from_slice(&mmio_addr);
        }
    }
    let mmio_end = code.len() as u64;
    code.extend_from_slice(&[0x43, 0xF4]);
    (code, mmio_end)
}

fn expected_mmio_accesses(operation: MmioOperation) -> Vec<CommonExit> {
    let read = |gpa, size| CommonExit::Mmio {
        gpa: Gpa(gpa),
        size,
        write: None,
    };
    let write = |gpa, size, value| CommonExit::Mmio {
        gpa: Gpa(gpa),
        size,
        write: Some(value),
    };
    match operation {
        MmioOperation::ScalarLoad => vec![read(MMIO_GPA, 4)],
        MmioOperation::ScalarStore => vec![write(MMIO_GPA, 4, SCALAR_STORE_VALUE as u64)],
        MmioOperation::AddDword => vec![
            read(MMIO_GPA, 4),
            write(
                MMIO_GPA,
                4,
                u64::from(ADD_READ_VALUE.wrapping_add(u32::from(ADD_IMMEDIATE))),
            ),
        ],
        MmioOperation::MovdquLoad => vec![read(MMIO_GPA, 8), read(MMIO_GPA + 8, 8)],
        MmioOperation::MovdquStore => vec![
            write(MMIO_GPA, 8, MOVDQU_STORE_WORDS[0]),
            write(MMIO_GPA + 8, 8, MOVDQU_STORE_WORDS[1]),
        ],
    }
}

fn setup_mmio_guest(backend: &mut KvmBackend, mem: &mut GuestMem, operation: MmioOperation) -> u64 {
    let (code, mmio_end) = mmio_guest_code(operation);
    setup_real_mode(backend, mem, &code);

    let source: Vec<u8> = MOVDQU_STORE_WORDS
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect();
    backend
        .write_guest(Gpa(MMIO_SOURCE_GPA), &source)
        .expect("load MMIO RAM source");

    let mut initial = backend.save().expect("save MMIO setup state");
    initial.regs.rbx = 0;
    initial.sregs.ds.base = 0;
    initial.sregs.ds.limit = u32::MAX;
    initial.sregs.ds.g = 1;
    initial.sregs.cr4 |= 1 << 9;
    backend.restore(&initial).expect("restore MMIO setup state");
    mmio_end
}

fn service_mmio(backend: &mut KvmBackend, operation: MmioOperation) -> Vec<CommonExit> {
    let expected = expected_mmio_accesses(operation);
    let mut observed = Vec::with_capacity(expected.len());
    let mut next =
        Some(backend.run().unwrap_or_else(|e| {
            panic!("{}: run to first MMIO exit failed: {e}", operation.name())
        }));

    while let Some(exit) = next {
        let access = match exit {
            Exit::Common(access @ CommonExit::Mmio { .. }) => access,
            other => panic!(
                "{}: expected MMIO continuation, got {other:?}",
                operation.name()
            ),
        };
        let index = observed.len();
        assert_eq!(access, expected[index], "{}: MMIO access", operation.name());
        observed.push(access);

        let counts_before = backend.exit_counts();
        assert!(matches!(
            backend.run(),
            Err(vmm_backend::BackendError::PendingCompletion)
        ));
        assert_eq!(
            backend.exit_counts(),
            counts_before,
            "a rejected resume cannot add an MMIO exit"
        );

        if let CommonExit::Mmio { write: None, .. } = access {
            let value = match operation {
                MmioOperation::ScalarLoad => u64::from(SCALAR_READ_VALUE),
                MmioOperation::AddDword => u64::from(ADD_READ_VALUE),
                MmioOperation::MovdquLoad => MOVDQU_READ_WORDS[index],
                MmioOperation::ScalarStore | MmioOperation::MovdquStore => {
                    panic!("{}: unexpected read fragment", operation.name())
                }
            };
            backend
                .complete_read(value)
                .unwrap_or_else(|e| panic!("{}: complete MMIO read failed: {e}", operation.name()));
        }

        next = backend
            .finish_exit()
            .unwrap_or_else(|e| panic!("{}: finish MMIO exit failed: {e}", operation.name()));
    }

    assert_eq!(
        observed,
        expected,
        "{}: each MMIO access exactly once",
        operation.name()
    );
    observed
}

fn assert_mmio_completion_boundary(
    backend: &mut KvmBackend,
    operation: MmioOperation,
    mmio_end: u64,
    access_count: usize,
) -> VcpuState {
    let state = backend
        .save()
        .unwrap_or_else(|e| panic!("{}: save completion boundary failed: {e}", operation.name()));
    assert_eq!(
        state.regs.rip,
        0x1000 + mmio_end,
        "{}: RIP",
        operation.name()
    );
    assert_eq!(
        state.regs.rbx,
        0,
        "{}: INC BX ran too early",
        operation.name()
    );
    assert_eq!(
        backend.exit_counts().mmio,
        access_count as u64,
        "{}: MMIO exit count",
        operation.name()
    );
    match operation {
        MmioOperation::ScalarLoad => {
            assert_eq!(state.regs.rax, u64::from(SCALAR_READ_VALUE));
        }
        MmioOperation::ScalarStore => {
            assert_eq!(state.regs.rax, u64::from(SCALAR_STORE_VALUE));
        }
        MmioOperation::AddDword | MmioOperation::MovdquStore => {}
        MmioOperation::MovdquLoad => {
            let mut expected = [0u8; 16];
            expected[..8].copy_from_slice(&MOVDQU_READ_WORDS[0].to_le_bytes());
            expected[8..].copy_from_slice(&MOVDQU_READ_WORDS[1].to_le_bytes());
            assert!(
                state.xsave.len() >= 176,
                "{}: XSAVE too short",
                operation.name()
            );
            assert_eq!(
                &state.xsave[160..176],
                expected,
                "{}: XMM0",
                operation.name()
            );
        }
    }
    state
}

fn endpoint(
    backend: &mut KvmBackend,
    mem: &mut GuestMem,
    operation: MmioOperation,
) -> (VcpuState, Vec<u8>) {
    let state = backend
        .save()
        .unwrap_or_else(|e| panic!("{}: save endpoint failed: {e}", operation.name()));
    assert_eq!(
        state.regs.rbx,
        1,
        "{}: INC BX did not run once",
        operation.name()
    );
    (logical_endpoint_state(state), mem.as_mut_slice().to_vec())
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored (see file header)"]
fn serviced_mmio_is_exactly_snapshottable_across_scalar_rmw_and_movdqu() {
    for operation in [
        MmioOperation::ScalarLoad,
        MmioOperation::ScalarStore,
        MmioOperation::AddDword,
        MmioOperation::MovdquLoad,
        MmioOperation::MovdquStore,
    ] {
        let expected = expected_mmio_accesses(operation);
        let mut snapshot = None;
        let mut snapshot_ram: Option<Vec<u8>> = None;
        let mut endpoints = Vec::new();

        for mode in 0..3 {
            let mut mem = GuestMem::new(0x10000);
            let mut backend = new_backend_or_explain();
            let mmio_end = setup_mmio_guest(&mut backend, &mut mem, operation);

            if mode == 2 {
                let state = snapshot.as_ref().expect("MMIO boundary snapshot");
                let ram = snapshot_ram.as_ref().expect("MMIO boundary RAM snapshot");
                backend
                    .write_guest(Gpa(0), ram)
                    .expect("restore MMIO RAM snapshot");
                backend.restore(state).expect("cold restore MMIO boundary");
                assert_eq!(
                    backend.save().expect("save cold MMIO boundary"),
                    *state,
                    "{}: cold restore changes the completion boundary",
                    operation.name()
                );
            } else {
                let observed = service_mmio(&mut backend, operation);
                assert_eq!(
                    observed,
                    expected,
                    "{}: observed sequence",
                    operation.name()
                );
                let boundary = assert_mmio_completion_boundary(
                    &mut backend,
                    operation,
                    mmio_end,
                    expected.len(),
                );
                let counts = backend.exit_counts();

                assert_eq!(backend.finish_exit().expect("repeat MMIO finish"), None);
                assert_eq!(backend.exit_counts(), counts);
                assert_eq!(backend.save().expect("repeat MMIO capture"), boundary);
                assert_eq!(backend.exit_counts(), counts);

                if mode == 1 {
                    snapshot = Some(boundary);
                    snapshot_ram = Some(mem.as_mut_slice().to_vec());
                }
            }

            assert_eq!(
                backend.run().expect("continue MMIO guest to HLT"),
                Exit::Common(CommonExit::Idle),
                "{}: successor run",
                operation.name()
            );
            endpoints.push(endpoint(&mut backend, &mut mem, operation));
        }

        assert_eq!(
            endpoints[0],
            endpoints[1],
            "{}: uninterrupted vs save/continue",
            operation.name()
        );
        assert_eq!(
            endpoints[0],
            endpoints[2],
            "{}: uninterrupted vs cold restore",
            operation.name()
        );
    }
}

const MSR_INDEX: u32 = 0x10;
const MSR_ENTRY: u64 = 0x1000;
const GP_VECTOR: u64 = 13;
const GP_HANDLER: u64 = 0x2000;
const READ_EAX: u32 = 0x5566_7788;
const READ_EDX: u32 = 0x1122_3344;
const READ_VALUE: u64 = (READ_EDX as u64) << 32 | READ_EAX as u64;
const WRITE_EAX: u32 = 0xDDEE_FF00;
const WRITE_EDX: u32 = 0xAABB_CCDD;
const WRITE_VALUE: u64 = (WRITE_EDX as u64) << 32 | WRITE_EAX as u64;

#[derive(Clone, Copy, Debug)]
enum MsrOperation {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug)]
enum MsrResponse {
    Success,
    Fault,
}

fn msr_guest_code(operation: MsrOperation) -> Vec<u8> {
    let mut code = Vec::with_capacity(match operation {
        MsrOperation::Read => 10,
        MsrOperation::Write => 22,
    });
    code.push(0x66);
    code.push(0xB9);
    code.extend_from_slice(&MSR_INDEX.to_le_bytes());
    match operation {
        MsrOperation::Read => code.extend_from_slice(&[0x0F, 0x32]),
        MsrOperation::Write => {
            code.push(0x66);
            code.push(0xB8);
            code.extend_from_slice(&WRITE_EAX.to_le_bytes());
            code.push(0x66);
            code.push(0xBA);
            code.extend_from_slice(&WRITE_EDX.to_le_bytes());
            code.extend_from_slice(&[0x0F, 0x30]);
        }
    }
    code.extend_from_slice(&[0x43, 0xF4]);
    code
}

fn msr_rip(operation: MsrOperation) -> u64 {
    MSR_ENTRY
        + match operation {
            MsrOperation::Read => 6,
            MsrOperation::Write => 18,
        }
}

fn setup_msr_guest(backend: &mut KvmBackend, mem: &mut GuestMem, operation: MsrOperation) {
    let code = msr_guest_code(operation);
    setup_real_mode(backend, mem, &code);

    backend
        .write_guest(Gpa(4 * GP_VECTOR), &[0x00, 0x20, 0x00, 0x00])
        .expect("load #GP IVT");
    backend
        .write_guest(Gpa(GP_HANDLER), &[0x46, 0xF4])
        .expect("load #GP handler");

    let mut initial = backend.save().expect("initialize instruction witnesses");
    initial.regs.rbx = 0;
    initial.regs.rsi = 0;
    backend.restore(&initial).expect("reset BX/SI witnesses");
}

fn run_to_msr(backend: &mut KvmBackend, operation: MsrOperation) -> (VcpuState, ExitCounts) {
    match (operation, backend.run().expect("run to MSR")) {
        (MsrOperation::Read, Exit::Arch(X86Exit::Rdmsr { index })) => {
            assert_eq!(
                index, MSR_INDEX,
                "RDMSR index must reach the userspace filter"
            );
        }
        (MsrOperation::Write, Exit::Arch(X86Exit::Wrmsr { index, value })) => {
            assert_eq!(
                index, MSR_INDEX,
                "WRMSR index must reach the userspace filter"
            );
            assert_eq!(value, WRITE_VALUE, "WRMSR must expose split EDX:EAX value");
        }
        (operation, other) => panic!("expected {operation:?} exit, got {other:?}"),
    }

    let before = backend.save().expect("save MSR boundary before completion");
    assert_eq!(before.regs.rip, msr_rip(operation));
    assert_eq!(before.regs.rcx, MSR_INDEX as u64);
    assert_eq!(before.regs.rbx, 0, "MSR exit must precede INC BX");
    assert_eq!(before.regs.rsi, 0, "MSR exit must precede #GP handler");
    let physical_before = backend.physical_telemetry();
    assert_eq!(
        backend
            .read_x86_regs()
            .expect("narrow pending MSR registers"),
        before.regs
    );
    assert_eq!(
        backend
            .read_x86_cpuid_state()
            .expect("narrow pending MSR CPUID state"),
        vmm_backend::X86CpuidState {
            cr4: before.sregs.cr4,
            xcr0: before.xcr0
        },
    );
    assert_eq!(
        backend.physical_telemetry(),
        physical_before,
        "narrow observations must not enter the guest"
    );
    assert!(
        matches!(
            backend.prepare_snapshot(),
            Err(BackendError::PendingCompletion)
        ),
        "narrow observations must not retire an unanswered MSR"
    );
    assert_eq!(backend.physical_telemetry(), physical_before);
    let counts = backend.exit_counts();
    assert_eq!(counts.total(), 1, "the MSR exit is the first guest exit");
    match operation {
        MsrOperation::Read => assert_eq!(counts.rdmsr, 1),
        MsrOperation::Write => assert_eq!(counts.wrmsr, 1),
    }
    (before, counts)
}

fn complete_msr(backend: &mut KvmBackend, operation: MsrOperation, response: MsrResponse) {
    match (operation, response) {
        (MsrOperation::Read, MsrResponse::Success) => backend
            .complete_read(READ_VALUE)
            .expect("complete RDMSR with host value"),
        (MsrOperation::Write, MsrResponse::Success) => {
            backend.complete_ok().expect("complete WRMSR successfully")
        }
        (_, MsrResponse::Fault) => backend.complete_fault().expect("complete MSR with #GP"),
    }
}

fn assert_msr_completion_boundary(
    backend: &mut KvmBackend,
    operation: MsrOperation,
    response: MsrResponse,
    counts: ExitCounts,
) -> VcpuState {
    let state = backend.save().expect("save completed MSR boundary");
    let physical_before = backend.physical_telemetry();
    assert_eq!(backend.read_x86_regs().unwrap(), state.regs);
    assert_eq!(
        backend.read_x86_cpuid_state().unwrap(),
        vmm_backend::X86CpuidState {
            cr4: state.sregs.cr4,
            xcr0: state.xcr0
        }
    );
    assert_eq!(backend.physical_telemetry(), physical_before);
    match response {
        MsrResponse::Success => {
            assert_eq!(state.regs.rip, msr_rip(operation) + 2);
            assert_eq!(
                state.regs.rbx, 0,
                "success completion must stop before INC BX"
            );
            assert_eq!(
                state.regs.rsi, 0,
                "success completion must skip #GP handler"
            );
            match operation {
                MsrOperation::Read => {
                    assert_eq!(state.regs.rax, READ_EAX as u64);
                    assert_eq!(state.regs.rdx, READ_EDX as u64);
                }
                MsrOperation::Write => {
                    assert_eq!(state.regs.rax, WRITE_EAX as u64);
                    assert_eq!(state.regs.rdx, WRITE_EDX as u64);
                }
            }
        }
        MsrResponse::Fault => {
            assert_eq!(state.regs.rip, msr_rip(operation));
            assert_eq!(
                state.regs.rbx, 0,
                "fault completion must stop before INC BX"
            );
            assert_eq!(
                state.regs.rsi, 0,
                "fault completion must stop before #GP handler"
            );
            assert_eq!(state.events.exception_pending, 1, "#GP must remain pending");
            assert_eq!(state.events.exception_nr, GP_VECTOR as u8);
        }
    }
    assert_eq!(
        backend.exit_counts(),
        counts,
        "completion/capture must not add a guest exit"
    );
    state
}

fn capture_msr_boundary(
    backend: &mut KvmBackend,
    operation: MsrOperation,
    response: MsrResponse,
    counts: ExitCounts,
) -> VcpuState {
    let captured = assert_msr_completion_boundary(backend, operation, response, counts);
    backend
        .retire_pending_completion()
        .expect("retire completed MSR boundary");
    assert_eq!(
        backend.exit_counts(),
        counts,
        "retirement adds no guest exit"
    );
    assert_eq!(
        backend.save().expect("save after MSR retirement"),
        captured,
        "MSR retirement must preserve the captured boundary"
    );
    backend
        .retire_pending_completion()
        .expect("repeat MSR retirement is inert");
    assert_eq!(
        backend.exit_counts(),
        counts,
        "repeat retirement adds no exit"
    );
    assert_eq!(
        backend.save().expect("save after repeated MSR retirement"),
        captured,
        "repeated retirement must be a fixpoint"
    );
    captured
}

fn continue_msr_guest(
    backend: &mut KvmBackend,
    response: MsrResponse,
    counts_before_msr: ExitCounts,
) -> VcpuState {
    assert_eq!(
        backend.run().expect("continue MSR guest to HLT"),
        Exit::Common(CommonExit::Idle)
    );
    let endpoint = backend.save().expect("save MSR endpoint");
    match response {
        MsrResponse::Success => {
            assert_eq!(endpoint.regs.rbx, 1, "successful MSR resumes at INC BX");
            assert_eq!(endpoint.regs.rsi, 0, "successful MSR skips #GP handler");
        }
        MsrResponse::Fault => {
            assert_eq!(endpoint.regs.rbx, 0, "faulting MSR must skip INC BX");
            assert_eq!(endpoint.regs.rsi, 1, "faulting MSR must reach #GP handler");
        }
    }
    let counts = backend.exit_counts();
    assert_eq!(counts.total(), counts_before_msr.total() + 1);
    assert_eq!(
        counts.idle, 1,
        "only HLT is observable after the MSR completion"
    );
    endpoint
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored (see file header)"]
fn serviced_exception_payload_round_trips_and_empty_restore_clears_it() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0x43, 0xF4]);
    let initial = backend.save().expect("initial state");
    let counts = backend.exit_counts();
    let mut pending = initial.clone();
    pending.events.exception_pending = 1;
    pending.events.exception_nr = 14;
    pending.events.exception_has_error_code = 1;
    pending.events.exception_error_code = 4;
    pending.events.exception_has_payload = 1;
    pending.events.exception_payload = 0x1234_5000;
    backend
        .restore(&pending)
        .expect("install pending page fault");
    assert_eq!(backend.save().expect("capture pending payload"), pending);
    assert_eq!(backend.exit_counts(), counts);

    let mut cold_mem = GuestMem::new(0x10000);
    let mut cold = new_backend_or_explain();
    setup_real_mode(&mut cold, &mut cold_mem, &[0x43, 0xF4]);
    let cold_counts = cold.exit_counts();
    cold.restore(&pending)
        .expect("cold restore pending payload");
    assert_eq!(cold.save().expect("capture cold payload"), pending);
    cold.restore(&initial).expect("clear pending payload");
    assert_eq!(cold.save().expect("capture cleared exception"), initial);
    assert_eq!(cold.exit_counts(), cold_counts);
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored (see file header)"]
fn serviced_msr_is_exactly_snapshottable_without_guest_execution() {
    for operation in [MsrOperation::Read, MsrOperation::Write] {
        for response in [MsrResponse::Success, MsrResponse::Fault] {
            let mut snapshot = None;
            let mut endpoints = Vec::new();
            for mode in 0..3 {
                let mut mem = GuestMem::new(0x10000);
                let mut backend = new_backend_or_explain();
                setup_msr_guest(&mut backend, &mut mem, operation);
                if mode == 2 {
                    let captured = snapshot.as_ref().expect("captured MSR snapshot");
                    backend
                        .restore(captured)
                        .expect("cold restore MSR boundary");
                    assert_eq!(
                        backend.save().expect("save cold-restored MSR boundary"),
                        *captured,
                        "cold restore must reproduce the exact MSR VcpuState"
                    );
                } else {
                    let (_, counts) = run_to_msr(&mut backend, operation);
                    complete_msr(&mut backend, operation, response);
                    if mode == 1 {
                        snapshot = Some(capture_msr_boundary(
                            &mut backend,
                            operation,
                            response,
                            counts,
                        ));
                    } else {
                        assert_msr_completion_boundary(&mut backend, operation, response, counts);
                    }
                }
                let counts_before_hlt = backend.exit_counts();
                let endpoint = continue_msr_guest(&mut backend, response, counts_before_hlt);
                endpoints.push((
                    logical_endpoint_state(endpoint),
                    mem.as_mut_slice().to_vec(),
                ));
            }
            assert_eq!(
                endpoints[0], endpoints[1],
                "{operation:?}/{response:?}: uninterrupted equals save-and-continue"
            );
            assert_eq!(
                endpoints[0], endpoints[2],
                "{operation:?}/{response:?}: uninterrupted equals cold restore"
            );
        }
    }
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn save_restore_round_trips_on_real_kvm() {
    const EFER: u32 = 0xc000_0080;
    const FS_BASE: u32 = 0xc000_0100;
    const GS_BASE: u32 = 0xc000_0101;

    let mut backend = new_backend_or_explain();
    let mut mem = GuestMem::new(0x10000);
    // SAFETY: as above.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map_memory");
    configure(&mut backend);

    let mut st = backend.save().expect("save");
    st.regs.rax = 0xDEAD_BEEF_CAFE_F00D;
    st.regs.rbx = 0x0123_4567_89AB_CDEF;
    st.regs.rip = 0x1000;
    backend.restore(&st).expect("restore");

    let a = backend.save().expect("save a");
    assert_eq!(a.regs.rax, 0xDEAD_BEEF_CAFE_F00D);
    assert_eq!(a.regs.rbx, 0x0123_4567_89AB_CDEF);

    assert_eq!(a.msrs.len(), 3, "all allow-stateful MSRs captured");
    assert!(a.xsave.len() >= 4096, "host-sized XSAVE2 image");

    backend.restore(&a).expect("restore a");
    let b = backend.save().expect("save b");
    assert_eq!(a, b, "restore→save must be a fixpoint on real KVM");

    let mut aliases = new_backend_or_explain();
    aliases
        .set_policy(&X86Policy {
            cpuid: long_mode_cpuid(),
            msr_filter: MsrFilter {
                allow_inkernel: vec![
                    MsrRange {
                        base: EFER,
                        count: 1,
                    },
                    MsrRange {
                        base: FS_BASE,
                        count: 2,
                    },
                ],
            },
        })
        .expect("set alias policy");
    let mut coherent = aliases.save().expect("save aliases");
    coherent.sregs.efer = 0x100;
    coherent.sregs.fs.base = 0x1234_5000;
    coherent.sregs.gs.base = 0x6789_0000;
    coherent.msrs.insert(EFER, coherent.sregs.efer);
    coherent.msrs.insert(FS_BASE, coherent.sregs.fs.base);
    coherent.msrs.insert(GS_BASE, coherent.sregs.gs.base);
    aliases
        .restore(&coherent)
        .expect("restore coherent aliases");
    let baseline = aliases.save().expect("save coherent aliases");
    assert_eq!(baseline.sregs.efer, baseline.msrs[&EFER]);
    assert_eq!(baseline.sregs.fs.base, baseline.msrs[&FS_BASE]);
    assert_eq!(baseline.sregs.gs.base, baseline.msrs[&GS_BASE]);
    assert_eq!(baseline.sregs.efer, 0x100);
    assert_eq!(baseline.sregs.fs.base, 0x1234_5000);
    assert_eq!(baseline.sregs.gs.base, 0x6789_0000);

    for index in [EFER, FS_BASE, GS_BASE] {
        let mut inconsistent = baseline.clone();
        inconsistent.regs.rax ^= 1;
        match index {
            EFER => inconsistent.sregs.efer ^= 0x100,
            FS_BASE => inconsistent.sregs.fs.base ^= 1,
            GS_BASE => inconsistent.sregs.gs.base ^= 1,
            _ => unreachable!(),
        }
        assert!(matches!(
            aliases.validate_restore_state(&inconsistent),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            aliases.restore(&inconsistent),
            Err(BackendError::InvalidState)
        ));
        let after = aliases.save().expect("save after rejected restore");
        assert_eq!(after.regs, baseline.regs, "{index:#x} changed registers");
        assert_eq!(after.sregs, baseline.sregs, "{index:#x} changed sregs");
        assert_eq!(after.msrs, baseline.msrs, "{index:#x} changed MSRs");
    }
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn efer_restore_requires_guest_cpuid_features_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    // SAFETY: guest RAM is page-aligned, remains allocated until after the backend is dropped, and no host slice aliases it while the guest runs.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map_memory");
    backend
        .set_policy(&X86Policy {
            cpuid: CpuidModel::default(),
            msr_filter: MsrFilter {
                allow_inkernel: vec![MsrRange {
                    base: 0x174,
                    count: 3,
                }],
            },
        })
        .expect("set policy without extended features");
    let baseline = backend.save().expect("save baseline");

    for (efer, field, bit) in [(1 << 8, "LME", 29), (1 << 11, "NXE", 20)] {
        let mut invalid = baseline.clone();
        invalid.regs.rax ^= 1;
        invalid.sregs.efer = efer;
        for result in [
            backend.validate_restore_state(&invalid),
            backend.restore(&invalid),
        ] {
            match result {
                Err(BackendError::EferFeatureAbsent {
                    field: rejected,
                    leaf: 0x8000_0001,
                    register: "edx",
                    bit: missing,
                }) => assert_eq!((rejected, missing), (field, bit)),
                other => panic!("EFER.{field} without its CPUID feature: {other:?}"),
            }
        }
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    configure(&mut backend);
    let mut valid = baseline.clone();
    valid.sregs.efer = 1 << 8;
    backend
        .restore(&valid)
        .expect("restore EFER.LME once CPUID advertises LM");
    assert_eq!(backend.save().expect("save EFER.LME").sregs.efer, 1 << 8);
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn sysenter_restore_rejects_values_kvm_cannot_preserve() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    // SAFETY: guest RAM is page-aligned, remains allocated until after the backend is dropped, and no host slice aliases it while the guest runs.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map_memory");
    backend
        .set_policy(&X86Policy {
            cpuid: CpuidModel {
                entries: vec![CpuidEntry {
                    leaf: 0,
                    ebx: u32::from_le_bytes(*b"Genu"),
                    edx: u32::from_le_bytes(*b"ineI"),
                    ecx: u32::from_le_bytes(*b"ntel"),
                    ..Default::default()
                }],
                ..Default::default()
            },
            msr_filter: MsrFilter {
                allow_inkernel: vec![MsrRange {
                    base: 0x174,
                    count: 3,
                }],
            },
        })
        .expect("set Intel-compatible test policy");
    let baseline = backend.save().expect("save baseline");

    for (index, value) in [(0x174, 1 << 32), (0x175, 1 << 63), (0x176, 1 << 56)] {
        let mut invalid = baseline.clone();
        invalid.regs.rax ^= 1;
        invalid.msrs.insert(index, value);
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut canonical = baseline.clone();
    canonical.msrs.insert(0x174, u64::from(u32::MAX));
    canonical.msrs.insert(0x175, 0x0000_7fff_ffff_ffff);
    canonical.msrs.insert(0x176, 0xffff_8000_0000_0000);
    backend
        .restore(&canonical)
        .expect("restore canonical values");
    let restored = backend.save().expect("save canonical values");
    assert_eq!(restored.msrs, canonical.msrs);
    assert_eq!(restored.regs, canonical.regs);
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn cr8_restore_rejects_out_of_range_priority_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    // SAFETY: guest RAM is page-aligned, remains allocated until after the backend is dropped, and no host slice aliases it while the guest runs.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map_memory");
    configure(&mut backend);
    let baseline = backend.save().expect("save baseline");

    let mut invalid = baseline.clone();
    invalid.sregs.cr8 = 0x10;
    invalid.regs.rax ^= 1;
    assert!(matches!(
        backend.validate_restore_state(&invalid),
        Err(BackendError::InvalidState)
    ));
    assert!(matches!(
        backend.restore(&invalid),
        Err(BackendError::InvalidState)
    ));
    assert_eq!(backend.save().expect("save after rejection"), baseline);

    let mut valid = baseline.clone();
    valid.sregs.cr8 = 0x0f;
    backend.restore(&valid).expect("restore valid CR8");
    let restored = backend.save().expect("save valid CR8");
    assert_eq!(restored.sregs.cr8, 0x0f);
    assert_eq!(restored.regs, valid.regs);
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn rflags_restore_rejects_nonarchitectural_bits_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    // SAFETY: guest RAM is page-aligned, remains allocated until after the backend is dropped, and no host slice aliases it while the guest runs.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map_memory");
    configure(&mut backend);
    let baseline = backend.save().expect("save baseline");

    let mut invalid = baseline.clone();
    invalid.regs.rflags &= !2;
    invalid.regs.rax ^= 1;
    assert!(matches!(
        backend.validate_restore_state(&invalid),
        Err(BackendError::InvalidState)
    ));
    assert!(matches!(
        backend.restore(&invalid),
        Err(BackendError::InvalidState)
    ));
    assert_eq!(backend.save().expect("save after rejection"), baseline);

    for bit in [3, 5, 15, 22, 63] {
        let mut invalid = baseline.clone();
        invalid.regs.rflags |= 1 << bit;
        invalid.regs.rax ^= 1;
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.regs.rflags |= 1;
    valid.regs.rax ^= 1;
    backend.restore(&valid).expect("restore valid RFLAGS");
    let restored = backend.save().expect("save valid RFLAGS");
    assert_eq!(restored, valid);
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn rflags_vm_restore_rejects_real_mode_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");
    assert_eq!(baseline.sregs.cr0 & 1, 0);

    let mut invalid = baseline.clone();
    invalid.regs.rflags |= 1 << 17;
    invalid.regs.rax ^= 1;
    assert!(matches!(
        backend.validate_restore_state(&invalid),
        Err(BackendError::InvalidState)
    ));
    assert!(matches!(
        backend.restore(&invalid),
        Err(BackendError::InvalidState)
    ));
    assert_eq!(backend.save().expect("save after rejection"), baseline);

    let mut valid = baseline.clone();
    valid.regs.rflags |= 1;
    valid.regs.rax ^= 1;
    backend
        .restore(&valid)
        .expect("restore valid real-mode flags");
    assert_eq!(backend.save().expect("save valid real-mode flags"), valid);
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn segment_encoding_restore_rejects_oversized_fields_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");

    for field in 0..4 {
        let mut invalid = baseline.clone();
        match field {
            0 => invalid.sregs.cs.type_ |= 0x10,
            1 => invalid.sregs.cs.dpl = 4,
            2 => invalid.sregs.tr.type_ |= 0x10,
            _ => invalid.sregs.ds.dpl = 4,
        }
        invalid.regs.rax ^= 1;
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.sregs.ds.dpl = 3;
    backend
        .validate_restore_state(&valid)
        .expect("validate legal DPL");
    backend.restore(&valid).expect("restore legal DPL");
    assert_eq!(backend.save().expect("save legal DPL").sregs.ds.dpl, 3);
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn segment_one_bit_restore_rejects_oversized_flags_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");

    for field in 0..4 {
        let mut invalid = baseline.clone();
        match field {
            0 => invalid.sregs.cs.present = 2,
            1 => invalid.sregs.ds.l = 2,
            2 => invalid.sregs.tr.unusable = 2,
            _ => invalid.sregs.ldt.avl = 2,
        }
        invalid.regs.rax ^= 1;
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.sregs.ds.avl = 1;
    backend
        .validate_restore_state(&valid)
        .expect("validate AVL");
    backend.restore(&valid).expect("restore AVL");
    assert_eq!(backend.save().expect("save AVL").sregs.ds.avl, 1);
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn xsave_reserved_header_restore_rejects_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");
    assert!(baseline.xsave.len() >= 576);

    for offset in [528, 543, 575] {
        let mut invalid = baseline.clone();
        invalid.xsave[offset] = 1;
        invalid.sregs.cr2 ^= 1;
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.sregs.cr2 ^= 1;
    backend
        .validate_restore_state(&valid)
        .expect("validate XSAVE");
    backend.restore(&valid).expect("restore XSAVE");
    assert_eq!(
        backend.save().expect("save valid XSAVE").sregs.cr2,
        valid.sregs.cr2
    );
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn xsave_header_inputs_restore_rejects_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");
    assert!(baseline.xsave.len() >= 576);

    for variant in 0..6 {
        let mut invalid = baseline.clone();
        invalid.sregs.cr2 ^= 1;
        match variant {
            0 => {
                invalid.xsave_restore_bv = None;
                invalid.xsave[520..528].copy_from_slice(&(1u64 << 63).to_le_bytes());
            }
            1 => {
                invalid.xsave_restore_bv = None;
                invalid.xsave[520..528].copy_from_slice(&1u64.to_le_bytes());
            }
            2 | 3 => {
                invalid.xsave_restore_bv = (variant == 2).then_some(1u64 << 63);
                invalid.xsave[512..520].copy_from_slice(&(1u64 << 63).to_le_bytes());
            }
            _ => {
                invalid.xsave_restore_bv = (variant == 4).then_some(2);
                invalid.xsave[512..520].copy_from_slice(&2u64.to_le_bytes());
                invalid.xsave[24..28].copy_from_slice(&0x0001_1f80u32.to_le_bytes());
            }
        }
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.sregs.cr2 ^= 1;
    valid.xsave_restore_bv = Some(2);
    valid.xsave[512..520].copy_from_slice(&2u64.to_le_bytes());
    valid.xsave[24..28].copy_from_slice(&0x1f81u32.to_le_bytes());
    backend
        .validate_restore_state(&valid)
        .expect("validate standard XSAVE");
    backend.restore(&valid).expect("restore standard XSAVE");
    let observed = backend.save().expect("save valid XSAVE");
    assert_eq!(observed.sregs.cr2, valid.sregs.cr2);
    assert_eq!(observed.xsave[24..28], 0x1f81u32.to_le_bytes());
    assert_eq!(observed.xsave[512..520], 2u64.to_le_bytes());
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn event_flags_restore_checks_effective_set_mask_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");
    assert_ne!(
        baseline.events.flags & kvm_bindings::KVM_VCPUEVENT_VALID_PAYLOAD,
        0
    );

    for flags in [
        baseline.events.flags & !kvm_bindings::KVM_VCPUEVENT_VALID_SHADOW,
        baseline.events.flags | kvm_bindings::KVM_VCPUEVENT_VALID_SIPI_VECTOR,
    ] {
        let mut invalid = baseline.clone();
        invalid.events.flags = flags;
        invalid.sregs.cr2 ^= 1;
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.events.flags &= !kvm_bindings::KVM_VCPUEVENT_VALID_PAYLOAD;
    valid.sregs.cr2 ^= 1;
    backend
        .validate_restore_state(&valid)
        .expect("validate effective event restore flags");
    backend
        .restore(&valid)
        .expect("restore effective event flags");
    let observed = backend.save().expect("save restored state");
    assert_eq!(observed.events.flags, baseline.events.flags);
    assert_eq!(observed.sregs.cr2, valid.sregs.cr2);
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn event_shape_restore_rejects_noncanonical_fields_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");

    for variant in 0..7 {
        let mut invalid = baseline.clone();
        invalid.sregs.cr2 ^= 1;
        match variant {
            0 => invalid.events.nmi_pending = 4,
            1 => invalid.events.interrupt_soft = 1,
            2 => invalid.events.sipi_vector = 1,
            3 => invalid.events.interrupt_shadow = 4,
            4 => invalid.events.exception_pending = 2,
            5 => invalid.events.nmi_masked = 2,
            _ => invalid.events.triple_fault_pending = 1,
        }
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.sregs.cr2 ^= 1;
    backend
        .validate_restore_state(&valid)
        .expect("validate canonical events");
    backend.restore(&valid).expect("restore canonical events");
    let observed = backend.save().expect("save restored state");
    assert_eq!(observed.events, baseline.events);
    assert_eq!(observed.sregs.cr2, valid.sregs.cr2);
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));

    let mut pending_mem = GuestMem::new(0x10000);
    let mut pending_backend = new_backend_or_explain();
    setup_real_mode(&mut pending_backend, &mut pending_mem, &[0xf4]);
    let mut pending_nmis = pending_backend.save().expect("save unentered backend");
    pending_nmis.events.nmi_pending = 2;
    pending_backend
        .validate_restore_state(&pending_nmis)
        .expect("validate two pending NMIs");
    pending_backend
        .restore(&pending_nmis)
        .expect("restore two pending NMIs");
    assert_eq!(
        pending_backend
            .save()
            .expect("save pending NMIs")
            .events
            .nmi_pending,
        2
    );
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn event_dependent_fields_restore_rejects_unrestorable_values_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");

    for variant in 0..3 {
        let mut invalid = baseline.clone();
        invalid.sregs.cr2 ^= 1;
        match variant {
            0 => invalid.events.exception_has_payload = 1,
            1 => invalid.events.smi_inside_nmi = 1,
            _ => invalid.events.smi_latched_init = 1,
        }
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.sregs.cr2 ^= 1;
    backend
        .validate_restore_state(&valid)
        .expect("validate captured events");
    backend.restore(&valid).expect("restore captured events");
    let observed = backend.save().expect("save restored state");
    assert_eq!(observed.events, baseline.events);
    assert_eq!(observed.sregs.cr2, valid.sregs.cr2);
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn unusable_segment_restore_requires_canonical_shape_before_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let baseline = backend.save().expect("save baseline");

    for field in 0..4 {
        let mut invalid = baseline.clone();
        match field {
            0 => invalid.sregs.cs.present = 0,
            1 => invalid.sregs.ds.unusable = 1,
            2 => invalid.sregs.tr.present = 0,
            _ => invalid.sregs.ldt.unusable = 1,
        }
        invalid.regs.rax ^= 1;
        assert!(matches!(
            backend.validate_restore_state(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert!(matches!(
            backend.restore(&invalid),
            Err(BackendError::InvalidState)
        ));
        assert_eq!(backend.save().expect("save after rejection"), baseline);
    }

    let mut valid = baseline.clone();
    valid.sregs.ldt = vmm_backend::Segment {
        base: valid.sregs.ldt.base,
        selector: valid.sregs.ldt.selector,
        unusable: 1,
        ..Default::default()
    };
    backend
        .validate_restore_state(&valid)
        .expect("validate unusable LDT");
    backend.restore(&valid).expect("restore unusable LDT");
    assert_eq!(
        backend.save().expect("save unusable LDT").sregs.ldt,
        valid.sregs.ldt
    );
    assert!(matches!(backend.run(), Ok(Exit::Common(CommonExit::Idle))));
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn msr_filter_is_loud() {
    let code: &[u8] = &[
        0x66, 0xB9, 0x78, 0x56, 0x34, 0x12, 0x0F, 0x32, 0xB0, 0x99, 0xE6, 0x10, 0xF4,
    ];
    let gp_ivt: &[u8] = &[0x00, 0x20, 0x00, 0x00];
    let gp_handler: &[u8] = &[0xF4];

    let mut backend = new_backend_or_explain();
    let mut mem = GuestMem::new(0x10000);
    // SAFETY: as above.
    unsafe { backend.map_memory(Gpa(0), mem.as_mut_slice()) }.expect("map_memory");
    configure(&mut backend);
    backend
        .write_guest(Gpa(0x34), gp_ivt)
        .expect("load #GP IVT");
    backend.write_guest(Gpa(0x1000), code).expect("load stub");
    backend
        .write_guest(Gpa(0x2000), gp_handler)
        .expect("load handler");
    enter_real_mode_at(&mut backend, 0x1000);

    match backend.run().expect("run to RDMSR") {
        Exit::Arch(X86Exit::Rdmsr { index: 0x1234_5678 }) => {}
        other => panic!("expected RDMSR exit for the denied index, got {other:?}"),
    }
    backend.complete_fault().expect("complete_fault");
    match backend.run().expect("run after #GP") {
        Exit::Common(CommonExit::Idle) => {}
        Exit::Arch(X86Exit::Io { port, .. }) => {
            panic!("RDMSR was silently allowed (reached out 0x{port:x}) — filter not loud")
        }
        other => panic!("expected HLT from the #GP handler, got {other:?}"),
    }
    assert_eq!(backend.exit_counts().rdmsr, 1);
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn capabilities_report_the_stock_backend_name() {
    let backend = new_backend_or_explain();
    let caps = backend.capabilities();
    assert_eq!(caps.name, "kvm-stock");
}

const RF_CODE_GPA: u64 = 0x1000;
const RF_HANDLER_GPA: u64 = 0x2000;
const RF_STACK_TOP: u64 = 0x8000;
const RF_UART_PORT: u16 = 0x3F8;
const RF_WARM_MARKER: u8 = 0x42;
const RF_DEBUG_MARKER: u8 = 0x99;
const RF_RFLAGS: u64 = 0x1_0002;
const RF_DR7: u64 = 0x401;

const RF_PROGRAM: [u8; 8] = [0x43, 0xBA, 0xF8, 0x03, 0xB0, RF_WARM_MARKER, 0xEE, 0xF4];

const RF_HANDLER: [u8; 7] = [0xBA, 0xF8, 0x03, 0xB0, RF_DEBUG_MARKER, 0xEE, 0xF4];

fn setup_resume_flag_guest(backend: &mut KvmBackend, mem: &mut GuestMem, rflags: u64) {
    setup_real_mode(backend, mem, &RF_PROGRAM);
    backend
        .write_guest(Gpa(4), &[0x00, 0x20, 0x00, 0x00])
        .expect("load #DB IVT entry");
    backend
        .write_guest(Gpa(RF_HANDLER_GPA), &RF_HANDLER)
        .expect("load #DB handler");

    let mut state = backend.save().expect("save RF setup state");
    state.regs.rip = RF_CODE_GPA;
    state.regs.rbx = 0;
    state.regs.rsp = RF_STACK_TOP;
    state.regs.rflags = rflags;
    state.sregs.ss.base = 0;
    state.sregs.ss.limit = 0xFFFF;
    state.sregs.ss.selector = 0;
    state.sregs.ss.type_ = 3;
    state.sregs.ss.present = 1;
    state.sregs.ss.dpl = 0;
    state.sregs.ss.db = 0;
    state.sregs.ss.s = 1;
    state.sregs.ss.g = 0;
    state.sregs.ss.l = 0;
    state.sregs.ss.unusable = 0;
    state.sregs.idt.base = 0;
    state.sregs.idt.limit = 0x03FF;
    state.debugregs.db[0] = RF_CODE_GPA;
    state.debugregs.dr7 = RF_DR7;
    backend
        .restore(&state)
        .expect("restore RF breakpoint setup state");
}

struct ResumeFlagEndpoint {
    markers: Vec<u8>,
    state: VcpuState,
    ram: Vec<u8>,
}

fn run_resume_flag_guest(backend: &mut KvmBackend, mem: &mut GuestMem) -> ResumeFlagEndpoint {
    let mut markers = Vec::new();
    let mut halted = false;
    for _ in 0..4 {
        match backend.run().expect("run RF guest") {
            Exit::Arch(X86Exit::Io {
                port: RF_UART_PORT,
                size: 1,
                write: Some(value),
            }) => markers.push(value as u8),
            Exit::Common(CommonExit::Idle) => {
                halted = true;
                break;
            }
            other => panic!("RF guest produced unexpected exit: {other:?}"),
        }
    }
    assert!(halted, "RF guest did not reach HLT within the bounded run");
    ResumeFlagEndpoint {
        markers,
        state: backend.save().expect("save RF endpoint"),
        ram: mem.as_mut_slice().to_vec(),
    }
}

fn log_resume_flag_endpoint(label: &str, endpoint: &ResumeFlagEndpoint) {
    println!(
        "resume-flag {label}: markers={:?} rflags={:#x} rip={:#x} rbx={} dr0={:#x} dr7={:#x}",
        endpoint.markers,
        endpoint.state.regs.rflags,
        endpoint.state.regs.rip,
        endpoint.state.regs.rbx,
        endpoint.state.debugregs.db[0],
        endpoint.state.debugregs.dr7,
    );
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored (see file header)"]
fn resume_flag_preserves_instruction_breakpoint_continuation() {
    let original = {
        let mut mem = GuestMem::new(0x10000);
        let mut backend = new_backend_or_explain();
        setup_resume_flag_guest(&mut backend, &mut mem, RF_RFLAGS);
        let endpoint = run_resume_flag_guest(&mut backend, &mut mem);
        log_resume_flag_endpoint("original", &endpoint);
        endpoint
    };

    let (saved_state, saved_ram, saved_endpoint) = {
        let mut mem = GuestMem::new(0x10000);
        let mut backend = new_backend_or_explain();
        setup_resume_flag_guest(&mut backend, &mut mem, RF_RFLAGS);
        let before_ram = mem.as_mut_slice().to_vec();
        let before_counts = backend.exit_counts();
        let saved_state = backend.save().expect("save RF entry state");
        let repeated_state = backend.save().expect("repeat RF entry state");
        println!(
            "resume-flag saved-entry: rflags={:#x} rip={:#x} rbx={} dr0={:#x} dr7={:#x}",
            saved_state.regs.rflags,
            saved_state.regs.rip,
            saved_state.regs.rbx,
            saved_state.debugregs.db[0],
            saved_state.debugregs.dr7,
        );

        assert_eq!(saved_state.debugregs.db[0], RF_CODE_GPA, "saved DR0");
        assert_eq!(
            saved_state.debugregs.dr7 & 0xf0003,
            1,
            "DR0 must be enabled as a one-byte execution breakpoint"
        );
        assert_eq!(saved_state, repeated_state, "repeated RF saves differ");
        assert_eq!(
            backend.exit_counts(),
            before_counts,
            "save changed exit counts"
        );
        assert_eq!(mem.as_mut_slice(), before_ram, "save changed guest RAM");
        let saved_ram = before_ram;
        let saved_endpoint = run_resume_flag_guest(&mut backend, &mut mem);
        log_resume_flag_endpoint("save-and-continue", &saved_endpoint);
        (saved_state, saved_ram, saved_endpoint)
    };

    let rf_clear_control = {
        let mut mem = GuestMem::new(0x10000);
        let mut backend = new_backend_or_explain();
        setup_resume_flag_guest(&mut backend, &mut mem, RF_RFLAGS & !(1 << 16));
        let endpoint = run_resume_flag_guest(&mut backend, &mut mem);
        log_resume_flag_endpoint("rf-cleared-control", &endpoint);
        endpoint
    };

    let cold = {
        let mut mem = GuestMem::new(0x10000);
        let mut backend = new_backend_or_explain();
        setup_resume_flag_guest(&mut backend, &mut mem, RF_RFLAGS);
        backend
            .write_guest(Gpa(0), &saved_ram)
            .expect("restore RF guest RAM");
        backend
            .restore(&saved_state)
            .expect("cold restore RF entry state");
        let endpoint = run_resume_flag_guest(&mut backend, &mut mem);
        log_resume_flag_endpoint("cold", &endpoint);
        endpoint
    };

    assert_eq!(
        rf_clear_control.markers,
        vec![RF_DEBUG_MARKER],
        "RF-cleared control must take the armed instruction breakpoint"
    );
    assert_eq!(
        rf_clear_control.state.regs.rbx, 0,
        "the breakpoint must fault before INC BX"
    );
    assert_eq!(
        rf_clear_control.state.regs.rip,
        RF_HANDLER_GPA + RF_HANDLER.len() as u64
    );

    for (label, endpoint) in [
        ("original", &original),
        ("save-and-continue", &saved_endpoint),
        ("cold", &cold),
    ] {
        assert_eq!(endpoint.markers, vec![RF_WARM_MARKER], "{label} marker");
        assert_eq!(endpoint.state.regs.rbx, 1, "{label} INC BX");
    }
    assert_ne!(cold.markers, vec![RF_DEBUG_MARKER], "cold took #DB handler");

    assert_ne!(
        saved_state.regs.rflags & (1 << 16),
        0,
        "saved RF must be retained"
    );

    assert!(
        original.state == saved_endpoint.state,
        "original and save-and-continue endpoint CPU state differ"
    );
    assert!(
        original.state == cold.state,
        "original and cold endpoint CPU state differ"
    );
    assert!(
        original.ram == saved_endpoint.ram,
        "original and save-and-continue endpoint RAM differ"
    );
    assert!(
        original.ram == cold.ram,
        "original and cold endpoint RAM differ"
    );
}

#[test]
#[ignore = "live KVM; run on the determinism box with --ignored"]
fn nonnested_failed_restore_poisoned_after_partial_mutation() {
    let mut mem = GuestMem::new(0x10000);
    let mut backend = new_backend_or_explain();
    setup_real_mode(&mut backend, &mut mem, &[0xf4]);
    let mut invalid = backend.save().expect("save baseline");
    invalid.sregs.cr2 ^= 0x1000;
    invalid.debugregs.flags = 1;
    backend
        .validate_restore_state(&invalid)
        .expect("debug-register ioctl failure is after shape preflight");
    let error = backend
        .restore(&invalid)
        .expect_err("KVM rejects nonzero debug-register flags");
    assert!(
        matches!(
            &error,
            BackendError::KvmIoctl {
                ioctl: "KVM_SET_DEBUGREGS",
                source,
            } if source.kind() == std::io::ErrorKind::InvalidInput
        ),
        "{error}"
    );
    assert!(matches!(
        backend.save(),
        Err(BackendError::Internal("backend state mutation failed"))
    ));
    assert!(matches!(
        backend.run(),
        Err(BackendError::Internal("backend state mutation failed"))
    ));
}
