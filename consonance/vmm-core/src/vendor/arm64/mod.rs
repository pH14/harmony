// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{self, Write};

pub mod board;
pub mod bringup;
pub mod contract;
pub mod devices;
pub mod dispatch;
pub mod dtb;
pub mod entry;
pub mod image_loader;
pub mod records;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GicArchitectureDifference {
    pub field: &'static str,
    pub index: Option<usize>,
}

pub fn compare_gic_architecture(
    expected: &gicv3::GicState,
    actual: &gicv3::GicState,
) -> Result<(), GicArchitectureDifference> {
    macro_rules! scalar {
        ($field:ident) => {
            if expected.$field != actual.$field {
                return Err(GicArchitectureDifference {
                    field: stringify!($field),
                    index: None,
                });
            }
        };
    }
    scalar!(version);
    scalar!(impl_spis);
    scalar!(timer_hz);
    scalar!(timer_intid);
    scalar!(gicd_ctlr);
    scalar!(gicr_propbaser);
    scalar!(gicr_pendbaser);
    scalar!(pmr);
    scalar!(bpr0);
    scalar!(bpr1);
    scalar!(ctlr);
    scalar!(igrpen0);
    scalar!(igrpen1);
    scalar!(cntv_ctl);
    scalar!(cntv_cval);
    scalar!(timer_fired);
    macro_rules! array {
        ($field:ident) => {
            if let Some(index) = expected
                .$field
                .iter()
                .zip(actual.$field.iter())
                .position(|(a, b)| a != b)
            {
                return Err(GicArchitectureDifference {
                    field: stringify!($field),
                    index: Some(index),
                });
            }
        };
    }
    array!(group);
    array!(enable);
    array!(pending);
    array!(active);
    array!(line_level);
    array!(config);
    array!(priority);
    array!(ap0r);
    array!(ap1r);
    Ok(())
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Arm64ArchitecturalState {
    pub vcpu: vmm_backend::Arm64VcpuState,
    pub gic: Option<gicv3::GicState>,
}

impl Arm64ArchitecturalState {
    pub fn write_text(&self, mut out: impl Write) -> io::Result<()> {
        if self.vcpu.gic.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "architectural capture retains a non-canonical embedded GIC",
            ));
        }
        writeln!(out, "format consonance.arm64-architecture.v1")?;
        for (index, value) in self.vcpu.core.x.iter().enumerate() {
            writeln!(out, "core.x.{index} {value:016x}")?;
        }
        write_u64(&mut out, "core.sp", self.vcpu.core.sp)?;
        write_u64(&mut out, "core.pc", self.vcpu.core.pc)?;
        write_u64(&mut out, "core.pstate", self.vcpu.core.pstate)?;
        write_u64(&mut out, "core.sp_el1", self.vcpu.core.sp_el1)?;
        write_u64(&mut out, "core.elr_el1", self.vcpu.core.elr_el1)?;
        write_u64(&mut out, "core.spsr_el1", self.vcpu.core.spsr_el1)?;

        write_u64(&mut out, "sysregs.sctlr_el1", self.vcpu.sysregs.sctlr_el1)?;
        write_u64(&mut out, "sysregs.ttbr0_el1", self.vcpu.sysregs.ttbr0_el1)?;
        write_u64(&mut out, "sysregs.ttbr1_el1", self.vcpu.sysregs.ttbr1_el1)?;
        write_u64(&mut out, "sysregs.tcr_el1", self.vcpu.sysregs.tcr_el1)?;
        write_u64(&mut out, "sysregs.mair_el1", self.vcpu.sysregs.mair_el1)?;
        write_u64(&mut out, "sysregs.vbar_el1", self.vcpu.sysregs.vbar_el1)?;
        write_u64(&mut out, "sysregs.cpacr_el1", self.vcpu.sysregs.cpacr_el1)?;
        write_u64(&mut out, "sysregs.esr_el1", self.vcpu.sysregs.esr_el1)?;
        write_u64(&mut out, "sysregs.far_el1", self.vcpu.sysregs.far_el1)?;
        write_u64(&mut out, "sysregs.tpidr_el0", self.vcpu.sysregs.tpidr_el0)?;
        write_u64(&mut out, "sysregs.tpidr_el1", self.vcpu.sysregs.tpidr_el1)?;
        write_u64(
            &mut out,
            "sysregs.tpidrro_el0",
            self.vcpu.sysregs.tpidrro_el0,
        )?;
        write_u64(
            &mut out,
            "sysregs.cntkctl_el1",
            self.vcpu.sysregs.cntkctl_el1,
        )?;

        write_u64(
            &mut out,
            "sysregs.contextidr_el1",
            self.vcpu.sysregs.contextidr_el1,
        )?;
        write_u64(&mut out, "sysregs.amair_el1", self.vcpu.sysregs.amair_el1)?;
        write_u64(&mut out, "sysregs.par_el1", self.vcpu.sysregs.par_el1)?;
        write_u64(&mut out, "sysregs.csselr_el1", self.vcpu.sysregs.csselr_el1)?;
        write_u64(&mut out, "sysregs.afsr0_el1", self.vcpu.sysregs.afsr0_el1)?;
        write_u64(&mut out, "sysregs.afsr1_el1", self.vcpu.sysregs.afsr1_el1)?;

        for (index, value) in self.vcpu.simd_fp.q.iter().enumerate() {
            write!(out, "simd_fp.q.{index} ")?;
            write_hex(&mut out, value)?;
            writeln!(out)?;
        }
        write_u64(&mut out, "simd_fp.fpcr", self.vcpu.simd_fp.fpcr)?;
        write_u64(&mut out, "simd_fp.fpsr", self.vcpu.simd_fp.fpsr)?;

        write_u64_array(
            &mut out,
            "debug.breakpoint_value",
            &self.vcpu.debug.breakpoint_value,
        )?;
        write_u64_array(
            &mut out,
            "debug.breakpoint_control",
            &self.vcpu.debug.breakpoint_control,
        )?;
        write_u64_array(
            &mut out,
            "debug.watchpoint_value",
            &self.vcpu.debug.watchpoint_value,
        )?;
        write_u64_array(
            &mut out,
            "debug.watchpoint_control",
            &self.vcpu.debug.watchpoint_control,
        )?;
        write_u64(&mut out, "debug.mdccint_el1", self.vcpu.debug.mdccint_el1)?;
        write_u64(&mut out, "debug.mdscr_el1", self.vcpu.debug.mdscr_el1)?;
        write_bool(
            &mut out,
            "debug.trap_debug_exceptions",
            self.vcpu.debug.trap_debug_exceptions,
        )?;
        write_bool(
            &mut out,
            "debug.trap_debug_reg_accesses",
            self.vcpu.debug.trap_debug_reg_accesses,
        )?;

        write_u64(
            &mut out,
            "vtimer.cntv_ctl_el0",
            self.vcpu.vtimer.cntv_ctl_el0,
        )?;
        write_u64(
            &mut out,
            "vtimer.cntv_cval_el0",
            self.vcpu.vtimer.cntv_cval_el0,
        )?;
        write_bool(&mut out, "vtimer.masked", self.vcpu.vtimer.masked)?;
        write_bool(&mut out, "interrupts.irq", self.vcpu.interrupts.irq)?;
        write_bool(&mut out, "interrupts.fiq", self.vcpu.interrupts.fiq)?;
        writeln!(
            out,
            "mp_state {}",
            match self.vcpu.mp_state {
                vmm_backend::MpState::Runnable => 0,
                vmm_backend::MpState::Halted => 1,
            }
        )?;

        let Some(gic) = &self.gic else {
            writeln!(out, "gic none")?;
            return Ok(());
        };
        writeln!(out, "gic present")?;
        writeln!(out, "gic.version {:08x}", gic.version)?;
        writeln!(out, "gic.impl_spis {:08x}", gic.impl_spis)?;
        write_u64(&mut out, "gic.timer_hz", gic.timer_hz)?;
        writeln!(out, "gic.timer_intid {:08x}", gic.timer_intid)?;
        writeln!(out, "gic.gicd_ctlr {:08x}", gic.gicd_ctlr)?;
        write_u64(&mut out, "gic.gicr_propbaser", gic.gicr_propbaser)?;
        write_u64(&mut out, "gic.gicr_pendbaser", gic.gicr_pendbaser)?;
        write_u32_array(&mut out, "gic.group", &gic.group)?;
        write_u32_array(&mut out, "gic.enable", &gic.enable)?;
        write_u32_array(&mut out, "gic.pending", &gic.pending)?;
        write_u32_array(&mut out, "gic.active", &gic.active)?;
        write_u32_array(&mut out, "gic.line_level", &gic.line_level)?;
        write_u32_array(&mut out, "gic.config", &gic.config)?;
        for (index, value) in gic.priority.iter().enumerate() {
            writeln!(out, "gic.priority.{index} {value:02x}")?;
        }
        writeln!(out, "gic.pmr {:02x}", gic.pmr)?;
        writeln!(out, "gic.bpr0 {:02x}", gic.bpr0)?;
        writeln!(out, "gic.bpr1 {:02x}", gic.bpr1)?;
        write_u64(&mut out, "gic.ctlr", gic.ctlr)?;
        write_bool(&mut out, "gic.igrpen0", gic.igrpen0)?;
        write_bool(&mut out, "gic.igrpen1", gic.igrpen1)?;
        write_u32_array(&mut out, "gic.ap0r", &gic.ap0r)?;
        write_u32_array(&mut out, "gic.ap1r", &gic.ap1r)?;
        write_u64(&mut out, "gic.cntv_ctl", gic.cntv_ctl)?;
        write_u64(&mut out, "gic.cntv_cval", gic.cntv_cval)?;
        write_bool(&mut out, "gic.timer_fired", gic.timer_fired)
    }
}

fn write_u64(out: &mut impl Write, name: &str, value: u64) -> io::Result<()> {
    writeln!(out, "{name} {value:016x}")
}

fn write_bool(out: &mut impl Write, name: &str, value: bool) -> io::Result<()> {
    writeln!(out, "{name} {}", u8::from(value))
}

fn write_u64_array(out: &mut impl Write, name: &str, values: &[u64]) -> io::Result<()> {
    for (index, value) in values.iter().enumerate() {
        writeln!(out, "{name}.{index} {value:016x}")?;
    }
    Ok(())
}

fn write_u32_array(out: &mut impl Write, name: &str, values: &[u32]) -> io::Result<()> {
    for (index, value) in values.iter().enumerate() {
        writeln!(out, "{name}.{index} {value:08x}")?;
    }
    Ok(())
}

fn write_hex(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    for byte in bytes {
        write!(out, "{byte:02x}")?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arm64ArchitectureDifference {
    Vcpu {
        field: &'static str,
        index: Option<usize>,
    },
    GicPresence,
    Gic(GicArchitectureDifference),
}

pub fn compare_arm64_architecture(
    expected: &Arm64ArchitecturalState,
    actual: &Arm64ArchitecturalState,
) -> Result<(), Arm64ArchitectureDifference> {
    let a = &expected.vcpu;
    let b = &actual.vcpu;
    macro_rules! scalar {
        ($field:literal, $a:expr, $b:expr) => {
            if $a != $b {
                return Err(Arm64ArchitectureDifference::Vcpu {
                    field: $field,
                    index: None,
                });
            }
        };
    }
    macro_rules! array {
        ($field:literal, $a:expr, $b:expr) => {
            if let Some(index) = $a.iter().zip($b.iter()).position(|(x, y)| x != y) {
                return Err(Arm64ArchitectureDifference::Vcpu {
                    field: $field,
                    index: Some(index),
                });
            }
        };
    }

    array!("core.x", a.core.x, b.core.x);
    scalar!("core.sp", a.core.sp, b.core.sp);
    scalar!("core.pc", a.core.pc, b.core.pc);
    scalar!("core.pstate", a.core.pstate, b.core.pstate);
    scalar!("core.sp_el1", a.core.sp_el1, b.core.sp_el1);
    scalar!("core.elr_el1", a.core.elr_el1, b.core.elr_el1);
    scalar!("core.spsr_el1", a.core.spsr_el1, b.core.spsr_el1);

    scalar!(
        "sysregs.sctlr_el1",
        a.sysregs.sctlr_el1,
        b.sysregs.sctlr_el1
    );
    scalar!(
        "sysregs.ttbr0_el1",
        a.sysregs.ttbr0_el1,
        b.sysregs.ttbr0_el1
    );
    scalar!(
        "sysregs.ttbr1_el1",
        a.sysregs.ttbr1_el1,
        b.sysregs.ttbr1_el1
    );
    scalar!("sysregs.tcr_el1", a.sysregs.tcr_el1, b.sysregs.tcr_el1);
    scalar!("sysregs.mair_el1", a.sysregs.mair_el1, b.sysregs.mair_el1);
    scalar!("sysregs.vbar_el1", a.sysregs.vbar_el1, b.sysregs.vbar_el1);
    scalar!(
        "sysregs.cpacr_el1",
        a.sysregs.cpacr_el1,
        b.sysregs.cpacr_el1
    );
    scalar!("sysregs.esr_el1", a.sysregs.esr_el1, b.sysregs.esr_el1);
    scalar!("sysregs.far_el1", a.sysregs.far_el1, b.sysregs.far_el1);
    scalar!(
        "sysregs.contextidr_el1",
        a.sysregs.contextidr_el1,
        b.sysregs.contextidr_el1
    );
    scalar!(
        "sysregs.amair_el1",
        a.sysregs.amair_el1,
        b.sysregs.amair_el1
    );
    scalar!("sysregs.par_el1", a.sysregs.par_el1, b.sysregs.par_el1);
    scalar!(
        "sysregs.csselr_el1",
        a.sysregs.csselr_el1,
        b.sysregs.csselr_el1
    );
    scalar!(
        "sysregs.afsr0_el1",
        a.sysregs.afsr0_el1,
        b.sysregs.afsr0_el1
    );
    scalar!(
        "sysregs.afsr1_el1",
        a.sysregs.afsr1_el1,
        b.sysregs.afsr1_el1
    );
    scalar!(
        "sysregs.tpidr_el0",
        a.sysregs.tpidr_el0,
        b.sysregs.tpidr_el0
    );
    scalar!(
        "sysregs.tpidr_el1",
        a.sysregs.tpidr_el1,
        b.sysregs.tpidr_el1
    );
    scalar!(
        "sysregs.tpidrro_el0",
        a.sysregs.tpidrro_el0,
        b.sysregs.tpidrro_el0
    );
    scalar!(
        "sysregs.cntkctl_el1",
        a.sysregs.cntkctl_el1,
        b.sysregs.cntkctl_el1
    );

    array!("simd_fp.q", a.simd_fp.q, b.simd_fp.q);
    scalar!("simd_fp.fpcr", a.simd_fp.fpcr, b.simd_fp.fpcr);
    scalar!("simd_fp.fpsr", a.simd_fp.fpsr, b.simd_fp.fpsr);
    array!(
        "debug.breakpoint_value",
        a.debug.breakpoint_value,
        b.debug.breakpoint_value
    );
    array!(
        "debug.breakpoint_control",
        a.debug.breakpoint_control,
        b.debug.breakpoint_control
    );
    array!(
        "debug.watchpoint_value",
        a.debug.watchpoint_value,
        b.debug.watchpoint_value
    );
    array!(
        "debug.watchpoint_control",
        a.debug.watchpoint_control,
        b.debug.watchpoint_control
    );
    scalar!(
        "debug.mdccint_el1",
        a.debug.mdccint_el1,
        b.debug.mdccint_el1
    );
    scalar!("debug.mdscr_el1", a.debug.mdscr_el1, b.debug.mdscr_el1);
    scalar!(
        "debug.trap_debug_exceptions",
        a.debug.trap_debug_exceptions,
        b.debug.trap_debug_exceptions
    );
    scalar!(
        "debug.trap_debug_reg_accesses",
        a.debug.trap_debug_reg_accesses,
        b.debug.trap_debug_reg_accesses
    );
    scalar!(
        "vtimer.cntv_ctl_el0",
        a.vtimer.cntv_ctl_el0,
        b.vtimer.cntv_ctl_el0
    );
    scalar!(
        "vtimer.cntv_cval_el0",
        a.vtimer.cntv_cval_el0,
        b.vtimer.cntv_cval_el0
    );
    scalar!("vtimer.masked", a.vtimer.masked, b.vtimer.masked);
    scalar!("interrupts.irq", a.interrupts.irq, b.interrupts.irq);
    scalar!("interrupts.fiq", a.interrupts.fiq, b.interrupts.fiq);
    scalar!("mp_state", a.mp_state, b.mp_state);
    if a.gic.is_some() || b.gic.is_some() {
        return Err(Arm64ArchitectureDifference::Vcpu {
            field: "vcpu.gic",
            index: None,
        });
    }

    match (&expected.gic, &actual.gic) {
        (None, None) => Ok(()),
        (Some(expected), Some(actual)) => {
            compare_gic_architecture(expected, actual).map_err(Arm64ArchitectureDifference::Gic)
        }
        _ => Err(Arm64ArchitectureDifference::GicPresence),
    }
}

use control_proto::RegsView;
use vm_state::Arm64VmState;
use vmm_backend::{Arm64, Arm64Exit, Arm64VcpuState, Backend, CommonExit, Exit, Gpa};

pub use dispatch::Arm64Devices;

use crate::vendor::{SnapshotHashParts, Vendor};
use crate::vmm::{Step, Vmm, VmmError};

impl Vendor for Arm64 {
    type Devices = Arm64Devices;
    type RestorePrep = dispatch::Arm64RestorePrep;
    type Snapshot = Arm64VmState;

    fn new_devices() -> Self::Devices {
        Arm64Devices::new()
    }

    fn validate_vtime_clock_offset(clock_offset: u64) -> Result<(), VmmError> {
        if clock_offset != 0 {
            return Err(VmmError::ContractViolation(
                "arm64 virtual-time clock offset must be zero".to_string(),
            ));
        }
        Ok(())
    }

    fn mmio_holes() -> &'static [(u64, u64)] {
        &[]
    }

    fn dispatch_arch<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
        exit: Arm64Exit,
    ) -> Result<Step, VmmError> {
        match exit {
            Arm64Exit::Sysreg { sysreg, write } => vmm.dispatch_sysreg(sysreg, write),
        }
    }

    fn dispatch_mmio<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
        gpa: Gpa,
        size: u8,
        write: Option<u64>,
    ) -> Result<Step, VmmError> {
        vmm.dispatch_mmio_arm64(gpa, size, write)
    }

    fn is_doorbell_exit(exit: &Exit<Self>) -> bool {
        matches!(
            exit,
            Exit::Common(CommonExit::Mmio {
                gpa,
                size: 4,
                write: Some(_),
            }) if gpa.0 >= board::DOORBELL.0
                && gpa.0 < board::DOORBELL.0.saturating_add(board::DOORBELL.1)
        )
    }

    fn post_exit<B: Backend<A = Self>>(vmm: &mut Vmm<B>) -> Result<(), VmmError> {
        vmm.service_arm_clockevent_due()?;
        vmm.sync_arm_irq_pending()
    }

    fn normalize_virtual_time_exit(
        exit: &vmm_backend::Exit<Self>,
    ) -> Option<(crate::virtual_time::NormalizedEventClass, Vec<u8>)> {
        dispatch::normalize_virtual_time_exit_arm64(exit)
    }

    fn service_pending_irqs<B: Backend<A = Self>>(vmm: &mut Vmm<B>) -> Result<(), VmmError> {
        vmm.service_pending_irqs_arm64()
    }

    fn complete_irq_delivery<B: Backend<A = Self>>(vmm: &mut Vmm<B>) {
        vmm.complete_irq_delivery_arm64();
    }

    fn guest_interruptible<B: Backend<A = Self>>(vmm: &mut Vmm<B>) -> Result<bool, VmmError> {
        Ok(!vmm.arm64_irq_masked()?)
    }

    fn pending_deliverable_interrupt<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
    ) -> Result<bool, VmmError> {
        vmm.pending_deliverable_interrupt_arm64()
    }

    fn next_timer_deadline_vns<B: Backend<A = Self>>(vmm: &Vmm<B>) -> Option<u64> {
        vmm.next_timer_deadline_vns_arm64()
    }

    fn coverage_callback_vns() -> u64 {
        contract::virtual_time_timing().coverage_callback_vns
    }

    fn clockevent_trace_schedule<B: Backend<A = Self>>(vmm: &Vmm<B>) -> Option<(u64, u32)> {
        vmm.clockevent_trace_schedule_arm64()
    }

    fn restored_clockevent_trace_schedule_present<B: Backend<A = Self>>(
        vmm: &Vmm<B>,
        prep: &Self::RestorePrep,
    ) -> bool {
        vmm.restored_clockevent_trace_schedule_present_arm64(prep)
    }

    fn deliverable_timer_deadline_vns<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
    ) -> Result<Option<u64>, VmmError> {
        vmm.deliverable_timer_deadline_vns_arm64()
    }

    fn has_pending_guest_interrupt<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
    ) -> Result<bool, VmmError> {
        vmm.has_pending_guest_interrupt_arm64()
    }

    fn serial_capture(devices: &Self::Devices) -> &[u8] {
        devices.uart.capture()
    }

    fn inject_serial_input(devices: &mut Self::Devices, bytes: &[u8]) {
        devices.uart.inject_input(bytes);
    }

    fn encode_vcpu_chunk(vcpu: &Arm64VcpuState) -> Vec<u8> {
        dispatch::encode_vcpu_state(vcpu)
    }

    fn encode_device_state(devices: &Self::Devices) -> Vec<u8> {
        let mut v = Vec::new();
        for r in devices.uart.shadow_regs() {
            v.extend_from_slice(&r.to_le_bytes());
        }
        let input = devices.uart.pending_input();
        v.extend_from_slice(&(input.len() as u64).to_le_bytes());
        v.extend_from_slice(&input);
        v
    }

    fn hash_device_chunks(vcpu: &Arm64VcpuState, devices: &Self::Devices, out: &mut Vec<u8>) {
        let backend_gic = vcpu.gic.as_ref().map(records::gic_from_backend);
        let userspace_gic = devices.gic.as_ref().map(gicv3::Gicv3::snapshot);
        let gic = backend_gic.as_ref().or(userspace_gic.as_ref());
        if let Some(gic) = gic {
            let mut bytes = Vec::new();
            records::encode_gic_state(&mut bytes, gic);
            crate::vmm::put_chunk(out, b"GICV", &bytes);
        }
        if devices.clockevent != records::Arm64ClockeventState::default() {
            let mut bytes = Vec::new();
            records::encode_clockevent_state(&mut bytes, devices.clockevent);
            crate::vmm::put_chunk(out, b"PVCE", &bytes);
        }
    }

    fn contract_identity_hash<B: Backend<A = Self>>(vmm: &Vmm<B>) -> Option<[u8; 32]> {
        Some(contract::runtime_contract_hash(
            vmm.backend.capabilities().arch,
        ))
    }

    fn project_snapshot_hash_parts(snapshot: &Arm64VmState) -> Result<SnapshotHashParts, VmmError> {
        let state = records::decode_device_blob(&snapshot.devices.0)?;
        let mut device = Vec::new();
        for register in state.uart_regs {
            device.extend_from_slice(&register.to_le_bytes());
        }
        device.extend_from_slice(&(state.uart_input.len() as u64).to_le_bytes());
        device.extend_from_slice(&state.uart_input);
        let mut vendor_chunks = Vec::new();
        if let Some(gic) = &state.gic {
            let mut bytes = Vec::new();
            records::encode_gic_state(&mut bytes, gic);
            crate::vmm::put_chunk(&mut vendor_chunks, b"GICV", &bytes);
        }
        let clockevent = state
            .pvclock
            .map_or_else(records::Arm64ClockeventState::default, |pv| pv.clockevent);
        if clockevent != records::Arm64ClockeventState::default() {
            let mut bytes = Vec::new();
            records::encode_clockevent_state(&mut bytes, clockevent);
            crate::vmm::put_chunk(&mut vendor_chunks, b"PVCE", &bytes);
        }
        Ok(SnapshotHashParts {
            doorbell: (!state.doorbell.is_empty()).then_some(state.doorbell),
            serial: state.uart_capture,
            device,
            vendor_chunks,
            clock_offset: state.clock_offset,
            pvclock: state.pvclock.map(|pv| crate::vmm::PvclockSnapshot {
                gpa: pv.gpa,
                registrable: pv.registrable,
                armed: pv.armed,
            }),
        })
    }

    fn project_logical_snapshot<B: Backend<A = Self>>(
        _vmm: &Vmm<B>,
        snapshot: &mut Arm64VmState,
        vcpu: &Arm64VcpuState,
    ) {
        records::fill_vcpu_state(snapshot, vcpu);
    }

    fn regs_view(vcpu: &Arm64VcpuState) -> RegsView {
        let mut gpr = [0u64; 16];
        gpr.copy_from_slice(&vcpu.core.x[..16]);
        RegsView {
            version: RegsView::VERSION,
            gpr,
            rip: vcpu.core.pc,
            rflags: vcpu.core.pstate,
            seg: [0; 6],
            cr0: 0,
            cr3: 0,
            cr4: 0,
            moment: control_proto::Moment(0),
            vtime: 0,
        }
    }

    fn vcpu_components(vcpu: &Arm64VcpuState, out: &mut Vec<(&'static str, [u8; 32])>) {
        dispatch::vcpu_components(vcpu, out);
    }

    fn device_components(
        vcpu: &Arm64VcpuState,
        devices: &Self::Devices,
        out: &mut Vec<(&'static str, [u8; 32])>,
    ) {
        dispatch::device_components(vcpu, devices, out);
    }

    fn vcpu_has_inflight_injection(vcpu: &Arm64VcpuState) -> bool {
        vcpu.interrupts.irq || vcpu.interrupts.fiq
    }

    fn vcpu_has_active_injection(vcpu: &Arm64VcpuState) -> bool {
        let _ = vcpu;
        false
    }

    fn check_sealable_vcpu(vcpu: &Arm64VcpuState) -> Result<(), VmmError> {
        let _ = vcpu;
        Ok(())
    }

    fn build_vm_state<B: Backend<A = Self>>(vmm: &Vmm<B>, vcpu: &Arm64VcpuState) -> Arm64VmState {
        vmm.build_vm_state_arm64(vcpu)
    }

    fn validate_restore<B: Backend<A = Self>>(
        vmm: &Vmm<B>,
        s: &Arm64VmState,
    ) -> Result<(Arm64VcpuState, u64, Self::RestorePrep), VmmError> {
        vmm.validate_restore_arm64(s)
    }

    fn commit_restore<B: Backend<A = Self>>(vmm: &mut Vmm<B>, prep: Self::RestorePrep) {
        vmm.commit_restore_arm64(prep);
    }
}

#[cfg(test)]
mod comparator_tests {
    use super::*;

    #[test]
    fn architectural_text_helpers_emit_the_exact_frozen_shapes() {
        let mut out = Vec::new();
        write_u64(&mut out, "u64", 0x12).unwrap();
        write_bool(&mut out, "yes", true).unwrap();
        write_bool(&mut out, "no", false).unwrap();
        write_u64_array(&mut out, "a64", &[1, 2]).unwrap();
        write_u32_array(&mut out, "a32", &[3, 4]).unwrap();
        write_hex(&mut out, &[0x0a, 0xbc]).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "u64 0000000000000012\nyes 1\nno 0\na64.0 0000000000000001\na64.1 \\n+             0000000000000002\na32.0 00000003\na32.1 00000004\n0abc"
                .replace("\\n+             ", "")
        );
    }

    #[test]
    fn architectural_comparator_localizes_a_planted_gic_corruption() {
        let expected = board::new_gic().snapshot();
        let mut planted = expected.clone();
        planted.priority[27] ^= 1;
        assert_eq!(
            compare_gic_architecture(&expected, &planted),
            Err(GicArchitectureDifference {
                field: "priority",
                index: Some(27),
            })
        );
        let mut planted = expected.clone();
        planted.gicd_ctlr ^= 1 << 1;
        assert_eq!(
            compare_gic_architecture(&expected, &planted),
            Err(GicArchitectureDifference {
                field: "gicd_ctlr",
                index: None,
            })
        );
        for field in ["gicr_propbaser", "gicr_pendbaser"] {
            let mut planted = expected.clone();
            if field == "gicr_propbaser" {
                planted.gicr_propbaser = 0x1234_5180;
            } else {
                planted.gicr_pendbaser = 0x1234_0580;
            }
            assert_eq!(
                compare_gic_architecture(&expected, &planted),
                Err(GicArchitectureDifference { field, index: None })
            );
        }
        let mut planted = expected.clone();
        planted.bpr1 = 7;
        assert_eq!(
            compare_gic_architecture(&expected, &planted),
            Err(GicArchitectureDifference {
                field: "bpr1",
                index: None,
            })
        );
        let mut planted = expected.clone();
        planted.ap1r[2] = 1;
        assert_eq!(
            compare_gic_architecture(&expected, &planted),
            Err(GicArchitectureDifference {
                field: "ap1r",
                index: Some(2),
            })
        );
        let mut planted = expected.clone();
        planted.config[2] = 0x20000;
        assert_eq!(
            compare_gic_architecture(&expected, &planted),
            Err(GicArchitectureDifference {
                field: "config",
                index: Some(2),
            })
        );
        assert_eq!(compare_gic_architecture(&expected, &expected), Ok(()));
    }

    #[test]
    fn gic_cpu_interface_and_trigger_config_change_the_unconditional_device_hash_chunk() {
        let mut vcpu = Arm64VcpuState {
            gic: Some(records::gic_to_backend(&board::new_gic().snapshot())),
            ..Arm64VcpuState::default()
        };
        let devices = Arm64Devices::new();
        let mut before = Vec::new();
        <Arm64 as Vendor>::hash_device_chunks(&vcpu, &devices, &mut before);
        vcpu.gic.as_mut().unwrap().bpr1 = 7;
        let mut after = Vec::new();
        <Arm64 as Vendor>::hash_device_chunks(&vcpu, &devices, &mut after);
        assert_ne!(before, after);
        vcpu.gic.as_mut().unwrap().bpr1 = 0;
        vcpu.gic.as_mut().unwrap().ap1r[0] = 1;
        after.clear();
        <Arm64 as Vendor>::hash_device_chunks(&vcpu, &devices, &mut after);
        assert_ne!(before, after);
        vcpu.gic.as_mut().unwrap().ap1r[0] = 0;
        vcpu.gic.as_mut().unwrap().config[2] = 0x20000;
        after.clear();
        <Arm64 as Vendor>::hash_device_chunks(&vcpu, &devices, &mut after);
        assert_ne!(before, after);
    }

    #[test]
    fn spi_trigger_configuration_changes_whole_state_hash_without_snapshot_hashing() {
        use crate::vmm::GuestRam;
        use vmm_backend::{Arm64AsidBits, Arm64Caps, Arm64Policy, Capabilities, MockArm64Backend};

        let machine = |config| {
            let mut backend = MockArm64Backend::with_capabilities(Capabilities {
                name: "mock-kernel-gic",
                arch: Arm64Caps {
                    in_kernel_gic: true,
                    asid_bits: Arm64AsidBits::Eight,
                    smccc_workaround_levels: Arm64Caps::FIXED_SMCCC_WORKAROUND_LEVELS,
                    psci_profile: vmm_backend::Arm64PsciProfile::KvmPsci10,
                    gic_ctlr_fixed_bits: 0x8400,
                    gicd_iidr: 0x4b00_243b,
                    gicd_typer2: 0,
                    register_identity: [0; 32],
                },
            });
            backend.set_policy(&Arm64Policy::default()).unwrap();
            let mut gic = board::new_gic().snapshot();
            gic.config[2] = config;
            backend.set_state(Arm64VcpuState {
                gic: Some(records::gic_to_backend(&gic)),
                ..Arm64VcpuState::default()
            });
            Vmm::new(backend, GuestRam::new(0x4000).unwrap())
        };
        let mut level = machine(0);
        let mut edge = machine(0x20000);
        assert!(!level.snapshot_hashing_wired());
        assert_ne!(level.state_hash().unwrap(), edge.state_hash().unwrap());
        level.wire_snapshot_hashing();
        edge.wire_snapshot_hashing();
        assert_ne!(level.state_hash().unwrap(), edge.state_hash().unwrap());
    }

    #[test]
    fn full_architectural_comparator_localizes_a_planted_core_register() {
        let expected = Arm64ArchitecturalState {
            vcpu: vmm_backend::Arm64VcpuState::default(),
            gic: Some(board::new_gic().snapshot()),
        };
        let mut expected_text = Vec::new();
        expected.write_text(&mut expected_text).unwrap();
        assert!(expected_text.starts_with(b"format consonance.arm64-architecture.v1\n"));
        let mut planted = expected.clone();
        planted.vcpu.core.x[7] = 1;
        let mut planted_text = Vec::new();
        planted.write_text(&mut planted_text).unwrap();
        assert_ne!(expected_text, planted_text);
        assert_eq!(
            compare_arm64_architecture(&expected, &planted),
            Err(Arm64ArchitectureDifference::Vcpu {
                field: "core.x",
                index: Some(7),
            })
        );
        assert_eq!(compare_arm64_architecture(&expected, &expected), Ok(()));
        let mut repeated_text = Vec::new();
        expected.write_text(&mut repeated_text).unwrap();
        assert_eq!(expected_text, repeated_text);
    }

    #[test]
    fn architectural_capture_rejects_an_embedded_gic_as_noncanonical() {
        let gic = board::new_gic().snapshot();
        let embedded = Arm64ArchitecturalState {
            vcpu: vmm_backend::Arm64VcpuState {
                gic: Some(records::gic_to_backend(&gic)),
                ..Default::default()
            },
            gic: Some(gic),
        };
        assert_eq!(
            compare_arm64_architecture(&embedded, &embedded),
            Err(Arm64ArchitectureDifference::Vcpu {
                field: "vcpu.gic",
                index: None,
            })
        );
        assert_eq!(
            embedded.write_text(Vec::new()).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );

        let plain = Arm64ArchitecturalState {
            vcpu: vmm_backend::Arm64VcpuState::default(),
            gic: None,
        };
        assert_eq!(compare_arm64_architecture(&plain, &plain), Ok(()));
        let one_embedded = Arm64ArchitecturalState {
            vcpu: vmm_backend::Arm64VcpuState {
                gic: Some(records::gic_to_backend(&board::new_gic().snapshot())),
                ..Default::default()
            },
            gic: None,
        };
        assert!(matches!(
            compare_arm64_architecture(&plain, &one_embedded),
            Err(Arm64ArchitectureDifference::Vcpu {
                field: "vcpu.gic",
                ..
            })
        ));
    }

    #[test]
    fn arm64_device_hash_and_inflight_predicates_are_exact() {
        let vcpu = vmm_backend::Arm64VcpuState::default();
        let mut devices = Arm64Devices::new();
        let mut out = Vec::new();
        <Arm64 as Vendor>::hash_device_chunks(&vcpu, &devices, &mut out);
        assert!(out.is_empty());
        devices.clockevent.deadline = Some(7);
        <Arm64 as Vendor>::hash_device_chunks(&vcpu, &devices, &mut out);
        assert!(out.starts_with(b"PVCE"));

        for (irq, fiq, expected) in [
            (false, false, false),
            (true, false, true),
            (false, true, true),
            (true, true, true),
        ] {
            let state = vmm_backend::Arm64VcpuState {
                interrupts: vmm_backend::Arm64InterruptState { irq, fiq },
                ..Default::default()
            };
            assert_eq!(
                <Arm64 as Vendor>::vcpu_has_inflight_injection(&state),
                expected
            );
        }
    }

    #[test]
    fn doorbell_classifier_accepts_only_dword_stores_in_the_frame() {
        let ring = Exit::Common(CommonExit::Mmio {
            gpa: Gpa(board::DOORBELL.0),
            size: 4,
            write: Some(7),
        });
        assert!(<Arm64 as Vendor>::is_doorbell_exit(&ring));
        for exit in [
            Exit::Common(CommonExit::Mmio {
                gpa: Gpa(board::DOORBELL.0),
                size: 1,
                write: Some(7),
            }),
            Exit::Common(CommonExit::Mmio {
                gpa: Gpa(board::DOORBELL.0),
                size: 4,
                write: None,
            }),
            Exit::Common(CommonExit::Mmio {
                gpa: Gpa(board::DOORBELL.0.saturating_add(board::DOORBELL.1)),
                size: 4,
                write: Some(7),
            }),
        ] {
            assert!(!<Arm64 as Vendor>::is_doorbell_exit(&exit));
        }
    }
}
