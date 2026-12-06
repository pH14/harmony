// SPDX-License-Identifier: AGPL-3.0-or-later

use hypercall_proto::Service;
use vmm_backend::{Backend, CommonExit, Exit, Gpa, VcpuState, X86, X86Completion, X86Exit};
use vtime::VClockConfig;

use crate::snapshot::SnapshotError;
use crate::vendor::x86::contract::{self, MsrDisposition};
use crate::vendor::x86::devices::{
    ISA_DEBUG_EXIT_PORT, LegacyPlatform, PIC_MASTER_COMMAND, PIC_MASTER_DATA, PIC_SLAVE_COMMAND,
    PIC_SLAVE_DATA, REPORT_PORT, Uart8250,
};
use crate::vendor::x86::records::{self, DeviceState, LegacyState, UartState};
use crate::virtual_time::{DeviceClass, NormalizedEventClass};
use crate::vmm::{Step, TerminalReason, Vmm, VmmError};

pub struct X86Devices {
    pub(crate) nested_host: Option<contract::NestedHostContract>,
    pub(crate) uart: Uart8250,
    pub(crate) lapic: Option<lapic::Lapic>,
    pub(crate) legacy: Option<LegacyPlatform>,
    #[cfg(feature = "msr-diagnostics")]
    msr_diagnostics_remaining: u8,
}

impl X86Devices {
    pub(crate) fn new() -> Self {
        Self {
            nested_host: None,
            uart: Uart8250::new(),
            lapic: None,
            legacy: None,
            #[cfg(feature = "msr-diagnostics")]
            msr_diagnostics_remaining: 64,
        }
    }
}

pub(crate) const APIC_MMIO_BASE: u64 = 0xFEE0_0000;

pub(crate) const APIC_MMIO_END: u64 = 0xFEE0_1000;

pub(crate) const COM1_IRQ: u8 = 4;

pub(crate) const COM1_IRQ_VECTOR: u8 = 0x34;

pub(crate) const IA32_TSC: u32 = 0x10;

pub(crate) const IA32_TSC_ADJUST: u32 = 0x3b;

pub(super) fn bind_host_core_class(
    base: [u8; 32],
    class: Option<vmm_backend::HostCoreClass>,
) -> [u8; 32] {
    let Some(class) = class else {
        return base;
    };
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"harmony-x86-host-core-class-v1");
    hash.update(base);
    hash.update([class as u8]);
    hash.finalize().into()
}

pub(crate) const DOORBELL_PORT: u16 = 0x0CA1;

pub(crate) const VIRTUAL_TIME_TICK_PORT: u16 = 0x0CA3;
pub(crate) const IDLE_PORT: u16 = 0x0CA4;

pub(crate) const RFLAGS_IF: u64 = 1 << 9;

pub(crate) fn port_event_class(port: u16) -> NormalizedEventClass {
    if port == ISA_DEBUG_EXIT_PORT {
        NormalizedEventClass::Terminal
    } else if port == DOORBELL_PORT {
        NormalizedEventClass::Doorbell
    } else if Uart8250::owns(port) {
        NormalizedEventClass::DeviceMmio(DeviceClass::Serial)
    } else if matches!(port, 0x0020 | 0x0021 | 0x00A0 | 0x00A1 | 0x04D0 | 0x04D1) {
        NormalizedEventClass::DeviceMmio(DeviceClass::InterruptController)
    } else {
        NormalizedEventClass::DeviceMmio(DeviceClass::Paravirtual)
    }
}

fn msr_event_class(index: u32) -> NormalizedEventClass {
    if matches!(index, IA32_TSC | IA32_TSC_ADJUST) {
        NormalizedEventClass::TimeRead
    } else {
        NormalizedEventClass::ArchitecturalControl
    }
}

pub(crate) fn normalize_virtual_time_exit_x86(exit: &Exit<X86>) -> (NormalizedEventClass, Vec<u8>) {
    match exit {
        Exit::Common(CommonExit::Mmio { gpa, size, write }) => {
            let mut payload = gpa.0.to_le_bytes().to_vec();
            payload.push(*size);
            match write {
                Some(value) => {
                    payload.push(1);
                    payload.extend_from_slice(&value.to_le_bytes());
                }
                None => payload.push(0),
            }
            let class = if (APIC_MMIO_BASE..APIC_MMIO_END).contains(&gpa.0) {
                NormalizedEventClass::DeviceMmio(DeviceClass::InterruptController)
            } else {
                NormalizedEventClass::DeviceMmio(DeviceClass::Paravirtual)
            };
            (class, payload)
        }
        Exit::Common(CommonExit::Idle) => (NormalizedEventClass::Idle, Vec::new()),
        Exit::Common(CommonExit::Shutdown) => (NormalizedEventClass::Terminal, Vec::new()),
        Exit::Common(CommonExit::Hypercall(frame)) => {
            let mut payload = Vec::new();
            for arg in frame.args {
                payload.extend_from_slice(&arg.to_le_bytes());
            }
            (NormalizedEventClass::Doorbell, payload)
        }
        Exit::Arch(arch) => {
            let mut payload = vec![match arch {
                X86Exit::Io { .. } => 0u8,
                X86Exit::Rdmsr { .. } => 1,
                X86Exit::Wrmsr { .. } => 2,
                X86Exit::Cpuid { .. } => 3,
            }];
            let class = match arch {
                X86Exit::Io { port, size, write } => {
                    payload.extend_from_slice(&port.to_le_bytes());
                    payload.push(*size);
                    match write {
                        Some(value) => {
                            payload.push(1);
                            payload.extend_from_slice(&value.to_le_bytes());
                        }
                        None => payload.push(0),
                    }
                    port_event_class(*port)
                }
                X86Exit::Rdmsr { index } => {
                    payload.extend_from_slice(&index.to_le_bytes());
                    msr_event_class(*index)
                }
                X86Exit::Wrmsr { index, value } => {
                    payload.extend_from_slice(&index.to_le_bytes());
                    payload.extend_from_slice(&value.to_le_bytes());
                    msr_event_class(*index)
                }
                X86Exit::Cpuid { leaf, subleaf } => {
                    payload.extend_from_slice(&leaf.to_le_bytes());
                    payload.extend_from_slice(&subleaf.to_le_bytes());
                    NormalizedEventClass::ArchitecturalControl
                }
            };
            (class, payload)
        }
    }
}

impl<B: Backend<A = X86>> Vmm<B> {
    fn advance_virtual_time_for_port(&mut self, port: u16) -> Result<(), VmmError> {
        if !self.virtual_time_vtime_enabled() {
            return Ok(());
        }
        let vns = if port == VIRTUAL_TIME_TICK_PORT {
            contract::virtual_time_timing().execution_tick_vns
        } else {
            match port_event_class(port) {
                NormalizedEventClass::DeviceMmio(class) => {
                    contract::virtual_time_timing().mmio_vns(class)
                }
                _ => return Ok(()),
            }
        };
        self.advance_virtual_time_vtime(vns)
    }

    fn advance_virtual_time_for_msr(&mut self, disp: &MsrDisposition) -> Result<(), VmmError> {
        if !self.virtual_time_vtime_enabled() {
            return Ok(());
        }
        let timing = contract::virtual_time_timing();
        let vns = if matches!(disp, MsrDisposition::EmulateVtime) {
            timing.trapped_time_read_vns
        } else {
            timing.architectural_control_vns
        };
        self.advance_virtual_time_vtime(vns)
    }

    pub(crate) fn dispatch_out(
        &mut self,
        port: u16,
        size: u8,
        value: u32,
    ) -> Result<Step, VmmError> {
        if port == VIRTUAL_TIME_TICK_PORT {
            require_dword_io("OUT", port, size)?;
            if value != 1 {
                return Err(VmmError::ContractViolation(format!(
                    "execution-tick protocol fault: OUT {port:#06x} value {value:#x} (must be 1)"
                )));
            }
            self.advance_virtual_time_for_port(port)?;
            return Ok(Step::Continued);
        }
        if port == IDLE_PORT {
            require_dword_io("OUT", port, size)?;
            if value != 1 {
                return Err(VmmError::ContractViolation(format!(
                    "idle protocol fault: OUT {port:#06x} value {value:#x} (must be 1)"
                )));
            }
            self.advance_virtual_time_for_port(port)?;
            return self.on_idle();
        }
        if port == ISA_DEBUG_EXIT_PORT || Uart8250::owns(port) {
            require_byte_io("OUT", port, size)?;
        } else if port == REPORT_PORT || port == DOORBELL_PORT {
            require_dword_io("OUT", port, size)?;
        } else if self.devices.legacy.is_none() || !LegacyPlatform::owns(port) {
            return Err(VmmError::ContractViolation(format!(
                "unmodeled OUT to port {port:#06x} value {value:#x} (size {size})"
            )));
        }
        if matches!(
            port,
            PIC_MASTER_COMMAND | PIC_MASTER_DATA | PIC_SLAVE_COMMAND | PIC_SLAVE_DATA
        ) {
            require_byte_io("OUT", port, size)?;
        }
        self.advance_virtual_time_for_port(port)?;
        if port == ISA_DEBUG_EXIT_PORT {
            return Ok(self.terminate(TerminalReason::DebugExit { code: value as u8 }));
        }
        if Uart8250::owns(port) {
            self.devices.uart.write(port, value as u8);
            return Ok(Step::Continued);
        }
        if port == REPORT_PORT {
            self.report_stream.push(value);
            return Ok(Step::Continued);
        }
        if port == DOORBELL_PORT {
            return self.service_doorbell(value);
        }
        if let Some(legacy) = self.devices.legacy.as_mut()
            && LegacyPlatform::owns(port)
        {
            legacy.write(port, size, value);
            return Ok(Step::Continued);
        }
        Err(VmmError::ContractViolation(format!(
            "unmodeled OUT to port {port:#06x} value {value:#x} (size {size})"
        )))
    }

    pub(crate) fn dispatch_in(&mut self, port: u16, size: u8) -> Result<Step, VmmError> {
        if port == VIRTUAL_TIME_TICK_PORT || port == IDLE_PORT {
            return Err(VmmError::ContractViolation(format!(
                "execution-tick protocol fault: IN {port:#06x} (size {size}); the tick and idle \
                 ports are write-only"
            )));
        }
        if Uart8250::owns(port) {
            require_byte_io("IN", port, size)?;
        } else if self.devices.legacy.is_none() || !LegacyPlatform::owns(port) {
            return Err(VmmError::ContractViolation(format!(
                "unmodeled IN from port {port:#06x} (size {size})"
            )));
        }
        if matches!(
            port,
            PIC_MASTER_COMMAND | PIC_MASTER_DATA | PIC_SLAVE_COMMAND | PIC_SLAVE_DATA
        ) {
            require_byte_io("IN", port, size)?;
        }
        self.advance_virtual_time_for_port(port)?;
        if Uart8250::owns(port)
            && let Some(byte) = self.devices.uart.read_in(port)
        {
            self.complete_guest_read(u64::from(byte))?;
            return Ok(Step::Continued);
        }
        if let Some(legacy) = self.devices.legacy.as_ref()
            && LegacyPlatform::owns(port)
        {
            let value = legacy.read(port, size);
            self.complete_guest_read(value)?;
            return Ok(Step::Continued);
        }
        Err(VmmError::ContractViolation(format!(
            "unmodeled IN from port {port:#06x} (size {size})"
        )))
    }

    pub(crate) fn dispatch_mmio(
        &mut self,
        gpa: Gpa,
        size: u8,
        write: Option<u64>,
    ) -> Result<Step, VmmError> {
        let in_apic_page =
            self.devices.lapic.is_some() && (APIC_MMIO_BASE..APIC_MMIO_END).contains(&gpa.0);
        if !in_apic_page {
            return Err(VmmError::ContractViolation(format!(
                "unmodeled MMIO at {:#x} (size {size}); only the xAPIC page is modeled, and only on \
                 the Linux boot path",
                gpa.0
            )));
        }
        if size != 4 {
            return Err(VmmError::ContractViolation(format!(
                "xAPIC MMIO at {:#x} has size {size}; only 4-byte register accesses are modeled",
                gpa.0
            )));
        }
        let offset = (gpa.0 - APIC_MMIO_BASE) as u32;
        lapic::Lapic::validate_mmio_offset(offset)
            .map_err(|e| VmmError::ContractViolation(format!("xAPIC access {offset:#x}: {e}")))?;
        if self.virtual_time_vtime_enabled() {
            self.advance_virtual_time_vtime(
                contract::virtual_time_timing().interrupt_controller_mmio_vns,
            )?;
        }
        let now_vns = self.now_vns()?;
        match write {
            None => {
                let lapic = self
                    .devices
                    .lapic
                    .as_mut()
                    .expect("in_apic_page implies wired");
                let value = lapic.mmio_read(offset, now_vns).map_err(|e| {
                    VmmError::ContractViolation(format!("xAPIC read {offset:#x}: {e}"))
                })?;
                self.complete_guest_read(u64::from(value))?;
                Ok(Step::Continued)
            }
            Some(v) => {
                let (schedule_before, schedule_after) = {
                    let lapic = self
                        .devices
                        .lapic
                        .as_mut()
                        .expect("in_apic_page implies wired");
                    let before = lapic
                        .next_timer_deadline()
                        .map(|deadline| (deadline, u32::from(lapic.timer_vector())));
                    lapic.mmio_write(offset, v as u32, now_vns).map_err(|e| {
                        VmmError::ContractViolation(format!("xAPIC write {offset:#x}: {e}"))
                    })?;
                    (
                        before,
                        lapic
                            .next_timer_deadline()
                            .map(|deadline| (deadline, u32::from(lapic.timer_vector()))),
                    )
                };
                if schedule_after != schedule_before {
                    match schedule_after {
                        Some((deadline_vns, timer_id)) => {
                            self.trace_clockevent_schedule_vns(deadline_vns, timer_id)?;
                        }
                        None => self.trace_clockevent_cancel()?,
                    }
                }
                Ok(Step::Continued)
            }
        }
    }

    pub(crate) fn service_lapic_timer_due(&mut self) -> Result<(), VmmError> {
        if !self.virtual_time_vtime_enabled() || self.devices.lapic.is_none() {
            return Ok(());
        }
        let now_vns = self.now_vns()?;
        let (fired, next_deadline, timer_id) = {
            let lapic = self.devices.lapic.as_mut().expect("is_some checked above");
            let fired = lapic.advance_to(now_vns);
            (
                fired,
                lapic.next_timer_deadline(),
                u32::from(lapic.timer_vector()),
            )
        };
        if fired {
            self.trace_clockevent_delivery()?;
            if let Some(deadline_vns) = next_deadline {
                self.trace_clockevent_schedule_vns(deadline_vns, timer_id)?;
            }
        }
        Ok(())
    }

    pub(crate) fn service_pending_irqs(&mut self) -> Result<(), VmmError> {
        if self.devices.lapic.is_none() {
            return Ok(());
        }
        let now_vns = self.now_vns()?;
        let lapic_vector = {
            let lapic = self.devices.lapic.as_mut().expect("is_some checked above");
            lapic.advance_to(now_vns);
            lapic.peek_interrupt()
        };
        let vector = lapic_vector.or_else(|| self.pending_serial_vector());
        self.backend.set_pending_irq(vector)?;
        Ok(())
    }

    pub(crate) fn pending_serial_vector(&self) -> Option<u8> {
        let legacy = self.devices.legacy.as_ref()?;
        (self.devices.uart.serial_irq_asserted() && !legacy.irq_masked(COM1_IRQ))
            .then_some(COM1_IRQ_VECTOR)
    }

    pub(crate) fn complete_irq_delivery(&mut self) {
        while self.backend.take_accepted_interrupt().is_some() {
            if let Some(lapic) = self.devices.lapic.as_mut() {
                lapic.take_interrupt();
            }
        }
    }

    pub(crate) fn dispatch_rdmsr(&mut self, index: u32) -> Result<Step, VmmError> {
        let disp = self
            .devices
            .nested_host
            .as_ref()
            .and_then(|contract| contract.rdmsr_disposition(index))
            .unwrap_or_else(|| contract::rdmsr_disposition(index));
        self.advance_virtual_time_for_msr(&disp)?;
        #[cfg(feature = "msr-diagnostics")]
        self.diagnose_msr(MsrDir::Read, index, None, &disp);
        match disp {
            MsrDisposition::AllowFixed(v) => {
                self.complete_guest_read(v)?;
                Ok(Step::Continued)
            }
            MsrDisposition::DenyGp => {
                self.complete_guest_fault()?;
                Ok(Step::Continued)
            }
            MsrDisposition::EmulateVtime => self.rdmsr_vtime(index),
            MsrDisposition::AllowStateful | MsrDisposition::DenyIgnoreWrite => {
                Err(VmmError::ContractViolation(format!(
                    "RDMSR {index:#x} surfaced with a non-userspace disposition {disp:?}"
                )))
            }
        }
    }

    pub(crate) fn dispatch_wrmsr(&mut self, index: u32, value: u64) -> Result<Step, VmmError> {
        let disp = contract::wrmsr_disposition(index, value);
        self.advance_virtual_time_for_msr(&disp)?;
        #[cfg(feature = "msr-diagnostics")]
        self.diagnose_msr(MsrDir::Write, index, Some(value), &disp);
        match disp {
            MsrDisposition::DenyIgnoreWrite => {
                self.backend.complete_ok()?;
                Ok(Step::Continued)
            }
            MsrDisposition::DenyGp | MsrDisposition::AllowFixed(_) => {
                self.complete_guest_fault()?;
                Ok(Step::Continued)
            }
            MsrDisposition::EmulateVtime => self.wrmsr_vtime(index, value),
            MsrDisposition::AllowStateful => Err(VmmError::ContractViolation(format!(
                "WRMSR {index:#x} surfaced but is allow-stateful (should be in-kernel)"
            ))),
        }
    }

    pub(crate) fn dispatch_cpuid(&mut self, leaf: u32, subleaf: u32) -> Result<Step, VmmError> {
        if self.virtual_time_vtime_enabled() {
            self.advance_virtual_time_vtime(
                contract::virtual_time_timing().architectural_control_vns,
            )?;
        }
        let state = self.backend.read_x86_cpuid_state()?;
        let mut base = lookup_cpuid(leaf, subleaf);
        if let Some(contract) = &self.devices.nested_host {
            base = lookup_cpuid_in_model(&contract.cpuid_model(), leaf, subleaf);
        }
        let resolved = contract::resolve_cpuid(base, state.cr4, state.xcr0);
        self.backend.complete_arch(X86Completion::Cpuid {
            eax: resolved.eax,
            ebx: resolved.ebx,
            ecx: resolved.ecx,
            edx: resolved.edx,
        })?;
        let mut result = vec![2];
        for value in [resolved.eax, resolved.ebx, resolved.ecx, resolved.edx] {
            result.extend_from_slice(&value.to_le_bytes());
        }
        self.record_guest_completion(&result)?;
        Ok(Step::Continued)
    }

    pub(crate) fn rdmsr_vtime(&mut self, index: u32) -> Result<Step, VmmError> {
        let value = {
            let Some(vt) = self.vtime.as_mut() else {
                return Err(VmmError::ContractViolation(format!(
                    "emulate-vtime RDMSR {index:#x} surfaced but V-time is not wired (stock \
                     backend?) — refusing to supply a host value"
                )));
            };
            match index {
                IA32_TSC => vt.guest_clock(),
                IA32_TSC_ADJUST => vt.guest_clock_offset,
                other => {
                    return Err(VmmError::ContractViolation(format!(
                        "emulate-vtime RDMSR {other:#x} is not a V-time MSR (only IA32_TSC 0x10 and \
                         IA32_TSC_ADJUST 0x3b are emulate-vtime)"
                    )));
                }
            }
        };
        self.complete_guest_read(value)?;
        Ok(Step::Continued)
    }

    pub(crate) fn wrmsr_vtime(&mut self, index: u32, value: u64) -> Result<Step, VmmError> {
        {
            let Some(vt) = self.vtime.as_mut() else {
                return Err(VmmError::ContractViolation(format!(
                    "emulate-vtime WRMSR {index:#x} surfaced but V-time is not wired (stock \
                     backend?) — refusing to emulate"
                )));
            };
            match index {
                IA32_TSC => {
                    vt.guest_clock_offset = value.wrapping_sub(vt.clock.guest_ticks());
                }
                IA32_TSC_ADJUST => {
                    vt.guest_clock_offset = value;
                }
                other => {
                    return Err(VmmError::ContractViolation(format!(
                        "emulate-vtime WRMSR {other:#x} is not a V-time MSR (only IA32_TSC 0x10 and \
                         IA32_TSC_ADJUST 0x3b are emulate-vtime)"
                    )));
                }
            }
        }
        self.backend.complete_ok()?;
        Ok(Step::Continued)
    }

    #[cfg(feature = "msr-diagnostics")]
    fn diagnose_msr(&mut self, dir: MsrDir, index: u32, data: Option<u64>, disp: &MsrDisposition) {
        if self.devices.msr_diagnostics_remaining == 0 {
            return;
        }
        self.devices.msr_diagnostics_remaining -= 1;
        let rip = self.backend.read_x86_regs().map(|regs| regs.rip);
        loud_msr(dir, index, data, rip, self.effective_vns(), disp);
    }

    pub fn wire_lapic(&mut self, lapic: lapic::Lapic) -> &mut Self {
        self.devices.lapic = Some(lapic);
        self.devices.legacy = Some(LegacyPlatform::new());
        self
    }

    pub fn lapic_wired(&self) -> bool {
        self.devices.lapic.is_some()
    }

    pub(crate) fn has_pending_guest_interrupt_x86(&mut self) -> Result<bool, VmmError> {
        if self.devices.lapic.is_none() {
            return Ok(self.pending_serial_vector().is_some());
        }
        let now = self.now_vns()?;
        let lapic_pending = {
            let lapic = self.devices.lapic.as_mut().expect("is_some checked above");
            lapic.advance_to(now);
            lapic.peek_interrupt().is_some()
        };
        Ok(lapic_pending || self.pending_serial_vector().is_some())
    }

    pub(crate) fn build_vm_state(&self, vcpu: &VcpuState) -> vm_state::VmState {
        let mut s = vm_state::VmState::default();
        records::fill_vcpu_state(&mut s, vcpu);
        let tsc_adjust = match &self.vtime {
            Some(vt) => {
                s.vtime = vm_state::VtimeState {
                    guest_hz: vt.cfg.guest_hz,
                    guest_base: vt.cfg.guest_base,
                    snapshot_vns: vt.clock.vns(),
                };
                s.hypercall = vt.entropy.save_state();
                vt.guest_clock_offset
            }
            None => 0,
        };
        let dev = DeviceState {
            tsc_adjust,
            report_stream: self.report_stream.clone(),
            uart: UartState {
                capture: self.devices.uart.capture().to_vec(),
                input: self.devices.uart.pending_input(),
                regs: *self.devices.uart.shadow_regs(),
                dlab: self.devices.uart.dlab(),
                dlm: self.devices.uart.dlm(),
            },
            lapic: self.devices.lapic.as_ref().map(|l| l.snapshot()),
            legacy: self.devices.legacy.as_ref().map(|l| {
                let imr = l.pic_imr();
                LegacyState {
                    config_address: l.config_address(),
                    master_imr: imr[0],
                    slave_imr: imr[1],
                }
            }),
            events: records::canonical_events(&vcpu.events),
            pvclock: self.pvclock_snapshot(),
        };
        s.devices = records::encode_device_blob(&dev);
        if cfg!(harmony_omit_nested_state)
            && let Some(contract) = &self.devices.nested_host
        {
            let format = contract.format();
            let mut bytes = vmm_backend::arch::x86::inactive_nested_state(format);
            if format == vmm_backend::arch::x86::NestedFormat::Svm && s.sregs.efer & (1 << 12) != 0
            {
                bytes[..2].fill(0);
            }
            s.nested_state = Some(bytes);
        }
        s.contract_hash = self.contract_hash_for_class_x86(vcpu.host_core_class);
        s
    }

    pub(crate) fn contract_hash_for_class_x86(
        &self,
        class: Option<vmm_backend::HostCoreClass>,
    ) -> [u8; 32] {
        let base = self
            .devices
            .nested_host
            .as_ref()
            .map_or_else(contract::contract_hash, contract::NestedHostContract::hash);
        bind_host_core_class(base, class)
    }

    pub(crate) fn validate_restore_x86(
        &self,
        s: &vm_state::VmState,
    ) -> Result<(VcpuState, u64, X86RestorePrep), VmmError> {
        let saved_vendor = s
            .host_cpu_vendor
            .map(vmm_backend::HostCpuVendor::from_bytes);
        let current_vendor = self.backend.host_cpu_vendor();
        if saved_vendor != current_vendor {
            return Err(VmmError::Snapshot(SnapshotError::HostCpuVendorMismatch {
                saved: saved_vendor,
                current: current_vendor,
            }));
        }
        let current = self.backend.host_core_class();
        if s.contract_hash != self.contract_hash_for_class_x86(current) {
            let saved = [
                None,
                Some(vmm_backend::HostCoreClass::Performance),
                Some(vmm_backend::HostCoreClass::Efficiency),
            ]
            .into_iter()
            .find(|&class| self.contract_hash_for_class_x86(class) == s.contract_hash);
            return Err(VmmError::Snapshot(match saved {
                Some(saved) => SnapshotError::HostCoreClassMismatch { saved, current },
                None => SnapshotError::ContractMismatch,
            }));
        }
        match (self.devices.nested_host.as_ref(), &s.nested_state) {
            (Some(contract), Some(bytes)) => contract
                .format()
                .validate(bytes, contract.format().maximum_len())?,
            (None, None) => {}
            _ => {
                return Err(VmmError::ContractViolation(
                    "nested state does not match the snapshot contract".into(),
                ));
            }
        }
        vmm_backend::restore_xsave_image(&s.xsave.0, s.xsave_restore_bv).map_err(|error| {
            VmmError::ContractViolation(format!(
                "restore_vm_state: invalid XSAVE restore provenance: {error}"
            ))
        })?;
        let dev = records::decode_device_blob(&s.devices.0)?;
        if let Some(reason) = records::unrestorable_events(&dev.events) {
            return Err(VmmError::ContractViolation(format!(
                "restore_vm_state: {reason}"
            )));
        }
        let new_lapic = match (&dev.lapic, self.devices.lapic.is_some()) {
            (Some(ls), true) => Some(lapic::Lapic::restore(ls).map_err(|_| {
                SnapshotError::DeviceRestore("incoherent LapicState in device blob")
            })?),
            (Some(_), false) | (None, true) => {
                return Err(VmmError::ContractViolation(
                    "restore_vm_state: snapshot/VM xAPIC wiring mismatch (one has a LAPIC, the \
                     other does not) — restore into a VM composed like the snapshot source."
                        .to_string(),
                ));
            }
            (None, false) => None,
        };
        if dev.legacy.is_some() != self.devices.legacy.is_some() {
            return Err(VmmError::ContractViolation(
                "restore_vm_state: snapshot/VM legacy-platform wiring mismatch (one has the \
                 8259/PCI latches, the other does not) — restore into a VM composed like the \
                 snapshot source."
                    .to_string(),
            ));
        }
        self.pvclock_validate_restore(dev.pvclock.as_ref())?;
        let mut vcpu = records::vcpu_state_from(s);
        vcpu.host_core_class = self.backend.host_core_class();
        vcpu.events = records::events_for_restore(&dev.events);
        let clock_offset = dev.tsc_adjust;
        Ok((
            vcpu,
            clock_offset,
            X86RestorePrep {
                lapic: new_lapic,
                dev,
            },
        ))
    }

    pub(crate) fn commit_restore_x86(&mut self, prep: X86RestorePrep) {
        let X86RestorePrep { lapic, dev } = prep;
        if let Some(l) = lapic {
            self.devices.lapic = Some(l);
        }
        if let (Some(legacy), Some(ls)) = (self.devices.legacy.as_mut(), dev.legacy) {
            legacy.restore(ls.config_address, ls.master_imr, ls.slave_imr);
        }
        self.devices.uart.restore(
            dev.uart.capture,
            dev.uart.regs,
            dev.uart.dlab,
            dev.uart.dlm,
            dev.uart.input,
        );
        self.pvclock_commit_restore(dev.pvclock.as_ref());
        self.report_stream = dev.report_stream;
    }

    pub(crate) fn restored_clockevent_trace_schedule_present_x86(
        &self,
        prep: &X86RestorePrep,
    ) -> bool {
        prep.lapic
            .as_ref()
            .or(self.devices.lapic.as_ref())
            .and_then(lapic::Lapic::next_timer_deadline)
            .is_some()
    }
}

fn require_byte_io(dir: &str, port: u16, size: u8) -> Result<(), VmmError> {
    if size != 1 {
        return Err(VmmError::ContractViolation(format!(
            "{dir} to modeled byte port {port:#06x} with size {size} != 1 — a wider access is \
             unmodeled (fail closed, not a truncation)"
        )));
    }
    Ok(())
}

fn require_dword_io(dir: &str, port: u16, size: u8) -> Result<(), VmmError> {
    if size != 4 {
        return Err(VmmError::ContractViolation(format!(
            "{dir} to report port {port:#06x} with size {size} != 4 — the report channel is \
             dword-addressed (a reported value is one 32-bit OUT); a different width is unmodeled \
             (fail closed)"
        )));
    }
    Ok(())
}

#[cfg(feature = "msr-diagnostics")]
fn loud_msr(
    dir: MsrDir,
    index: u32,
    data: Option<u64>,
    rip: vmm_backend::Result<u64>,
    vns: Option<u64>,
    disp: &MsrDisposition,
) {
    eprintln!(
        "[vmm-core] msr-exit dir={} exit-reason={} index={index:#x} data={data:x?} \
         rip={rip:x?} vns={vns:?} disposition={disp:?}",
        dir.dir(),
        dir.exit_reason(),
    );
}

pub(crate) fn lookup_cpuid(leaf: u32, subleaf: u32) -> vmm_backend::CpuidEntry {
    lookup_cpuid_in_model(&contract::cpuid_model(), leaf, subleaf)
}

fn lookup_cpuid_in_model(
    model: &vmm_backend::CpuidModel,
    leaf: u32,
    subleaf: u32,
) -> vmm_backend::CpuidEntry {
    let mut leaf_only = None;
    for e in &model.entries {
        if e.leaf == leaf {
            if e.subleaf == subleaf {
                return *e;
            }
            if !e.subleaf_significant {
                leaf_only = Some(*e);
            }
        }
    }
    leaf_only.unwrap_or(vmm_backend::CpuidEntry {
        leaf,
        subleaf,
        ..Default::default()
    })
}

pub(crate) fn encode_lapic_state(s: &lapic::LapicState) -> Vec<u8> {
    let mut v = Vec::new();
    for x in [s.version, s.id] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.extend_from_slice(&s.timer_hz.to_le_bytes());
    for x in [
        s.tpr,
        s.svr,
        s.ldr,
        s.dfr,
        s.esr,
        s.icr_low,
        s.icr_high,
        s.divide_config,
    ] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    for word in s.isr.iter().chain(&s.tmr).chain(&s.irr).chain(&s.lvt) {
        v.extend_from_slice(&word.to_le_bytes());
    }
    v.extend_from_slice(&s.initial_count.to_le_bytes());
    v.extend_from_slice(&s.count_at_arm.to_le_bytes());
    v.extend_from_slice(&s.timer_arm_vns.to_le_bytes());
    v.push(u8::from(s.timer_running));
    v.push(u8::from(s.timer_pending));
    v
}

pub(crate) fn encode_vcpu_state(s: &VcpuState) -> Vec<u8> {
    let mut v = Vec::new();
    let r = &s.regs;
    for x in [
        r.rax, r.rbx, r.rcx, r.rdx, r.rsi, r.rdi, r.rsp, r.rbp, r.r8, r.r9, r.r10, r.r11, r.r12,
        r.r13, r.r14, r.r15, r.rip, r.rflags,
    ] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    for seg in [
        &s.sregs.cs,
        &s.sregs.ds,
        &s.sregs.es,
        &s.sregs.fs,
        &s.sregs.gs,
        &s.sregs.ss,
        &s.sregs.tr,
        &s.sregs.ldt,
    ] {
        encode_segment(&mut v, seg);
    }
    for dt in [&s.sregs.gdt, &s.sregs.idt] {
        v.extend_from_slice(&dt.base.to_le_bytes());
        v.extend_from_slice(&dt.limit.to_le_bytes());
    }
    for cr in [
        s.sregs.cr0,
        s.sregs.cr2,
        s.sregs.cr3,
        s.sregs.cr4,
        s.sregs.cr8,
        s.sregs.efer,
        s.sregs.apic_base,
        s.sregs.flags,
    ] {
        v.extend_from_slice(&cr.to_le_bytes());
    }
    for p in s.sregs.pdptrs {
        v.extend_from_slice(&p.to_le_bytes());
    }
    v.extend_from_slice(&s.xcr0.to_le_bytes());
    for d in s.debugregs.db {
        v.extend_from_slice(&d.to_le_bytes());
    }
    v.extend_from_slice(&s.debugregs.dr6.to_le_bytes());
    v.extend_from_slice(&s.debugregs.dr7.to_le_bytes());
    v.extend_from_slice(&s.debugregs.flags.to_le_bytes());
    encode_events(&mut v, &s.events);
    v.push(match s.mp_state {
        vmm_backend::MpState::Runnable => 0,
        vmm_backend::MpState::Halted => 1,
    });
    v.extend_from_slice(&(s.msrs.len() as u64).to_le_bytes());
    for (idx, val) in &s.msrs {
        v.extend_from_slice(&idx.to_le_bytes());
        v.extend_from_slice(&val.to_le_bytes());
    }
    v.extend_from_slice(&(s.xsave.len() as u64).to_le_bytes());
    v.extend_from_slice(&s.xsave);
    if let Some(restore_bv) = s.xsave_restore_bv {
        v.extend_from_slice(b"XSRB");
        v.extend_from_slice(&restore_bv.to_le_bytes());
    }
    if let Some(bytes) = &s.nested_state {
        v.extend_from_slice(b"NEST");
        v.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        v.extend_from_slice(bytes);
    }
    v
}

fn encode_segment(v: &mut Vec<u8>, seg: &vmm_backend::Segment) {
    v.extend_from_slice(&seg.base.to_le_bytes());
    v.extend_from_slice(&seg.limit.to_le_bytes());
    v.extend_from_slice(&seg.selector.to_le_bytes());
    let type_ = if seg.unusable != 0 { 0 } else { seg.type_ };
    v.extend_from_slice(&[
        type_,
        seg.present,
        seg.dpl,
        seg.db,
        seg.s,
        seg.l,
        seg.g,
        seg.avl,
        seg.unusable,
    ]);
}

fn encode_events(v: &mut Vec<u8>, raw: &vmm_backend::VcpuEvents) {
    let e = &records::canonical_events(raw);
    v.extend_from_slice(&[
        e.exception_injected,
        e.exception_nr,
        e.exception_has_error_code,
        e.exception_pending,
    ]);
    v.extend_from_slice(&e.exception_error_code.to_le_bytes());
    v.push(e.exception_has_payload);
    v.extend_from_slice(&e.exception_payload.to_le_bytes());
    v.extend_from_slice(&[
        e.interrupt_injected,
        e.interrupt_nr,
        e.interrupt_soft,
        e.interrupt_shadow,
        e.nmi_injected,
        e.nmi_pending,
        e.nmi_masked,
    ]);
    v.extend_from_slice(&e.sipi_vector.to_le_bytes());
    v.extend_from_slice(&e.flags.to_le_bytes());
    v.extend_from_slice(&[
        e.smi_smm,
        e.smi_pending,
        e.smi_inside_nmi,
        e.smi_latched_init,
        e.triple_fault_pending,
    ]);
}

pub fn contract_vclock_config() -> VClockConfig {
    VClockConfig {
        guest_hz: 2_000_000_000,
        guest_base: 0,
        vns_base: 0,
    }
}

#[cfg(feature = "msr-diagnostics")]
#[derive(Clone, Copy)]
pub(crate) enum MsrDir {
    Read,
    Write,
}

#[cfg(feature = "msr-diagnostics")]
impl MsrDir {
    pub(crate) fn dir(self) -> &'static str {
        match self {
            MsrDir::Read => "RDMSR",
            MsrDir::Write => "WRMSR",
        }
    }
    pub(crate) fn exit_reason(self) -> &'static str {
        match self {
            MsrDir::Read => "KVM_EXIT_X86_RDMSR",
            MsrDir::Write => "KVM_EXIT_X86_WRMSR",
        }
    }
}

pub struct X86RestorePrep {
    lapic: Option<lapic::Lapic>,
    dev: DeviceState,
}

pub(crate) fn vcpu_components(s: &VcpuState, out: &mut Vec<(&'static str, [u8; 32])>) {
    fn dig(bytes: &[u8]) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().into()
    }

    let mut gpr = Vec::new();
    let r = &s.regs;
    for x in [
        r.rax, r.rbx, r.rcx, r.rdx, r.rsi, r.rdi, r.rsp, r.rbp, r.r8, r.r9, r.r10, r.r11, r.r12,
        r.r13, r.r14, r.r15, r.rip, r.rflags,
    ] {
        gpr.extend_from_slice(&x.to_le_bytes());
    }
    out.push(("regs", dig(&gpr)));

    let mut seg = Vec::new();
    for sg in [
        &s.sregs.cs,
        &s.sregs.ds,
        &s.sregs.es,
        &s.sregs.fs,
        &s.sregs.gs,
        &s.sregs.ss,
        &s.sregs.tr,
        &s.sregs.ldt,
    ] {
        encode_segment(&mut seg, sg);
    }
    out.push(("segments", dig(&seg)));

    let mut dt = Vec::new();
    for t in [&s.sregs.gdt, &s.sregs.idt] {
        dt.extend_from_slice(&t.base.to_le_bytes());
        dt.extend_from_slice(&t.limit.to_le_bytes());
    }
    out.push(("desc-tables", dig(&dt)));

    let mut cr = Vec::new();
    for x in [
        s.sregs.cr0,
        s.sregs.cr2,
        s.sregs.cr3,
        s.sregs.cr4,
        s.sregs.cr8,
        s.sregs.efer,
        s.sregs.apic_base,
        s.sregs.flags,
    ] {
        cr.extend_from_slice(&x.to_le_bytes());
    }
    out.push(("control-regs", dig(&cr)));

    let mut pd = Vec::new();
    for x in s.sregs.pdptrs {
        pd.extend_from_slice(&x.to_le_bytes());
    }
    out.push(("pdptrs", dig(&pd)));
    out.push(("xcr0", dig(&s.xcr0.to_le_bytes())));

    let mut dr = Vec::new();
    for d in s.debugregs.db {
        dr.extend_from_slice(&d.to_le_bytes());
    }
    dr.extend_from_slice(&s.debugregs.dr6.to_le_bytes());
    dr.extend_from_slice(&s.debugregs.dr7.to_le_bytes());
    dr.extend_from_slice(&s.debugregs.flags.to_le_bytes());
    out.push(("debugregs", dig(&dr)));

    let mut ev = Vec::new();
    encode_events(&mut ev, &s.events);
    out.push(("events", dig(&ev)));

    let mp = match s.mp_state {
        vmm_backend::MpState::Runnable => 0u8,
        vmm_backend::MpState::Halted => 1,
    };
    out.push(("mp_state", dig(&[mp])));

    let mut msr = Vec::new();
    for (idx, val) in &s.msrs {
        msr.extend_from_slice(&idx.to_le_bytes());
        msr.extend_from_slice(&val.to_le_bytes());
    }
    out.push(("msrs", dig(&msr)));

    let xs = &s.xsave;
    let part = |lo: usize, hi: usize| {
        let (lo, hi) = (lo.min(xs.len()), hi.min(xs.len()));
        dig(&xs[lo..hi])
    };
    out.push(("xsave-legacy", part(0, 512)));
    let header_start = 512.min(xs.len());
    let header_end = 576.min(xs.len());
    out.push(("xsave-header", dig(&xs[header_start..header_end])));
    if let Some(value) = s.xsave_restore_bv {
        out.push(("xsave-restore-bv", dig(&value.to_le_bytes())));
    }
    if let Some(bytes) = &s.nested_state {
        out.push(("nested-state", dig(bytes)));
    }
    out.push(("xsave-extended", part(576, xs.len())));
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ObservationBackend {
        inner: vmm_backend::MockBackend,
        saves: usize,
        regs_reads: usize,
        cpuid_reads: usize,
        read_error: bool,
    }

    impl Backend for ObservationBackend {
        type A = X86;

        fn set_policy(&mut self, policy: &vmm_backend::X86Policy) -> vmm_backend::Result<()> {
            self.inner.set_policy(policy)
        }

        unsafe fn map_memory(&mut self, _gpa: Gpa, _host: &mut [u8]) -> vmm_backend::Result<()> {
            Err(vmm_backend::BackendError::Unsupported {
                what: "observation fixture memory mapping",
            })
        }

        fn run(&mut self) -> vmm_backend::Result<Exit<X86>> {
            self.inner.run()
        }

        fn inject(&mut self, event: vmm_backend::Injection) -> vmm_backend::Result<()> {
            self.inner.inject(event)
        }

        fn set_pending_irq(&mut self, id: Option<u8>) -> vmm_backend::Result<()> {
            self.inner.set_pending_irq(id)
        }

        fn take_accepted_interrupt(&mut self) -> Option<u8> {
            self.inner.take_accepted_interrupt()
        }

        fn read_x86_regs(&mut self) -> vmm_backend::Result<vmm_backend::VcpuRegs> {
            self.regs_reads += 1;
            if self.read_error {
                return Err(vmm_backend::BackendError::InvalidState);
            }
            self.inner.read_x86_regs()
        }

        fn read_x86_cpuid_state(&mut self) -> vmm_backend::Result<vmm_backend::X86CpuidState> {
            self.cpuid_reads += 1;
            if self.read_error {
                return Err(vmm_backend::BackendError::InvalidState);
            }
            self.inner.read_x86_cpuid_state()
        }

        fn complete_read(&mut self, value: u64) -> vmm_backend::Result<()> {
            self.inner.complete_read(value)
        }

        fn complete_fault(&mut self) -> vmm_backend::Result<()> {
            self.inner.complete_fault()
        }

        fn complete_ok(&mut self) -> vmm_backend::Result<()> {
            self.inner.complete_ok()
        }

        fn complete_hypercall(&mut self, ret: u64) -> vmm_backend::Result<()> {
            self.inner.complete_hypercall(ret)
        }

        fn complete_arch(&mut self, completion: X86Completion) -> vmm_backend::Result<()> {
            self.inner.complete_arch(completion)
        }

        fn save(&mut self) -> vmm_backend::Result<VcpuState> {
            self.saves += 1;
            Err(vmm_backend::BackendError::Internal(
                "unexpected full CPU capture",
            ))
        }

        fn restore(&mut self, state: &VcpuState) -> vmm_backend::Result<()> {
            self.inner.restore(state)
        }

        fn exit_counts(&self) -> vmm_backend::ExitCounts {
            self.inner.exit_counts()
        }

        fn reset_exit_counts(&mut self) {
            self.inner.reset_exit_counts();
        }

        fn capabilities(&self) -> vmm_backend::Capabilities<vmm_backend::X86Caps> {
            self.inner.capabilities()
        }
    }

    fn observed_vmm(exits: Vec<Exit<X86>>, state: VcpuState) -> Vmm<ObservationBackend> {
        let mut inner = vmm_backend::MockBackend::with_exits(exits);
        inner
            .set_policy(&vmm_backend::X86Policy::default())
            .unwrap();
        inner.set_state(state);
        let mut machine = Vmm::new(
            ObservationBackend {
                inner,
                saves: 0,
                regs_reads: 0,
                cpuid_reads: 0,
                read_error: false,
            },
            crate::vmm::GuestRam::new(0x1000).unwrap(),
        );
        machine.wire_vtime(
            crate::vmm::VtimeWiring::new_virtual_time(contract_vclock_config(), 37).unwrap(),
        );
        machine.defer_virtual_time_checkpoint_hashes().unwrap();
        machine
    }

    #[test]
    fn msr_dispatch_preserves_results_and_history_without_full_cpu_capture() {
        let exits = vec![
            Exit::Arch(X86Exit::Rdmsr { index: 0x17 }),
            Exit::Arch(X86Exit::Rdmsr { index: 0xdead_beef }),
            Exit::Arch(X86Exit::Wrmsr {
                index: 0x1b,
                value: 0,
            }),
            Exit::Arch(X86Exit::Wrmsr {
                index: 0x17,
                value: 0,
            }),
            Exit::Arch(X86Exit::Rdmsr { index: IA32_TSC }),
            Exit::Arch(X86Exit::Wrmsr {
                index: IA32_TSC_ADJUST,
                value: 123,
            }),
            Exit::Arch(X86Exit::Rdmsr {
                index: IA32_TSC_ADJUST,
            }),
        ];
        let mut baseline_backend = vmm_backend::MockBackend::with_exits(exits.clone());
        baseline_backend
            .set_policy(&vmm_backend::X86Policy::default())
            .unwrap();
        let mut baseline = Vmm::new(baseline_backend, crate::vmm::GuestRam::new(0x1000).unwrap());
        baseline.wire_vtime(
            crate::vmm::VtimeWiring::new_virtual_time(contract_vclock_config(), 37).unwrap(),
        );
        baseline.defer_virtual_time_checkpoint_hashes().unwrap();
        let mut machine = observed_vmm(exits.clone(), VcpuState::default());
        for _ in &exits {
            assert_eq!(machine.step().unwrap(), Step::Continued);
            assert_eq!(baseline.step().unwrap(), Step::Continued);
        }
        let completions = machine.backend.inner.completions();
        assert_eq!(completions, baseline.backend.completions());
        assert_eq!(completions[0], vmm_backend::Completion::Read(0));
        assert_eq!(completions[1], vmm_backend::Completion::Fault);
        assert_eq!(completions[2], vmm_backend::Completion::Ok);
        assert_eq!(completions[3], vmm_backend::Completion::Fault);
        assert_eq!(completions[6], vmm_backend::Completion::Read(123));
        assert_eq!(
            machine.save_vtime().unwrap(),
            baseline.save_vtime().unwrap()
        );
        assert_eq!(machine.event_history(), baseline.event_history());
        assert_eq!(machine.event_history().unwrap().count, exits.len() as u64);
        assert_eq!(machine.exit_counts().rdmsr, 4);
        assert_eq!(machine.exit_counts().wrmsr, 3);
        assert_eq!(machine.backend.saves, 0);
        assert_eq!(machine.backend.cpuid_reads, 0);
        assert_eq!(
            machine.backend.regs_reads,
            if cfg!(feature = "msr-diagnostics") {
                7
            } else {
                0
            }
        );
    }

    #[test]
    fn cpuid_dispatch_reads_only_live_control_state_and_propagates_errors() {
        for (cr4, xcr0) in [(0, 3), (1 << 18, 7)] {
            let state = VcpuState {
                sregs: vmm_backend::VcpuSregs {
                    cr4,
                    ..Default::default()
                },
                xcr0,
                ..Default::default()
            };
            let exits = vec![
                Exit::Arch(X86Exit::Cpuid {
                    leaf: 1,
                    subleaf: 0,
                }),
                Exit::Arch(X86Exit::Cpuid {
                    leaf: 0xd,
                    subleaf: 0,
                }),
            ];
            let mut machine = observed_vmm(exits, state);
            machine.step().unwrap();
            machine.step().unwrap();
            let vmm_backend::Completion::Cpuid { ecx, .. } = machine.backend.inner.completions()[0]
            else {
                panic!("CPUID completion")
            };
            let vmm_backend::Completion::Cpuid { ebx, .. } = machine.backend.inner.completions()[1]
            else {
                panic!("CPUID completion")
            };
            assert_eq!((ecx >> 27) & 1, u32::from(cr4 != 0));
            assert_eq!(ebx, if xcr0 == 7 { 0x340 } else { 0x240 });
            assert_eq!(machine.backend.cpuid_reads, 2);
            assert_eq!(machine.backend.regs_reads, 0);
            assert_eq!(machine.backend.saves, 0);
        }
        let mut machine = observed_vmm(
            vec![Exit::Arch(X86Exit::Cpuid {
                leaf: 1,
                subleaf: 0,
            })],
            VcpuState::default(),
        );
        machine.backend.read_error = true;
        assert!(matches!(
            machine.step(),
            Err(VmmError::Backend(vmm_backend::BackendError::InvalidState))
        ));
        assert!(machine.backend.inner.completions().is_empty());
        assert!(machine.backend.inner.has_pending());
        assert_eq!(machine.backend.saves, 0);
    }

    #[test]
    fn idle_interruptibility_reads_only_flags_and_propagates_errors() {
        for enabled in [false, true] {
            let state = VcpuState {
                regs: vmm_backend::VcpuRegs {
                    rflags: if enabled { RFLAGS_IF | 2 } else { 2 },
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut machine = observed_vmm(vec![Exit::Common(CommonExit::Idle)], state);
            machine.set_idle_wake_vns(Some(1000));
            let step = machine.step().unwrap();
            assert_eq!(step == Step::Continued, enabled);
            assert_eq!(
                machine.effective_vns(),
                Some(if enabled { 1000 } else { 0 })
            );
            assert_eq!(machine.backend.regs_reads, 1);
            assert_eq!(machine.backend.saves, 0);
        }
        let mut machine = observed_vmm(vec![Exit::Common(CommonExit::Idle)], VcpuState::default());
        machine.backend.read_error = true;
        assert!(matches!(
            machine.step(),
            Err(VmmError::Backend(vmm_backend::BackendError::InvalidState))
        ));
        assert_eq!(machine.backend.saves, 0);
    }

    #[test]
    #[cfg(feature = "msr-diagnostics")]
    fn detailed_msr_diagnostics_are_bounded_and_do_not_change_completion_on_read_error() {
        let mut machine = observed_vmm(
            vec![Exit::Arch(X86Exit::Rdmsr { index: 0x17 }); 130],
            VcpuState::default(),
        );
        machine.backend.read_error = true;
        for _ in 0..130 {
            assert_eq!(machine.step().unwrap(), Step::Continued);
        }
        assert_eq!(machine.backend.regs_reads, 64);
        assert_eq!(machine.backend.saves, 0);
        assert_eq!(
            machine.backend.inner.completions(),
            vec![vmm_backend::Completion::Read(0); 130]
        );
        assert_eq!(machine.devices.msr_diagnostics_remaining, 0);
        assert_eq!(machine.exit_counts().rdmsr, 130);
        assert_eq!(machine.event_history().unwrap().count, 130);
    }

    #[test]
    #[cfg(feature = "msr-diagnostics")]
    fn detailed_msr_budget_is_not_snapshotted_or_hashed() {
        let mut backend = vmm_backend::MockBackend::new();
        backend
            .set_policy(&vmm_backend::X86Policy::default())
            .unwrap();
        backend.set_state(xsave_state(None));
        let mut machine = Vmm::new(backend, crate::vmm::GuestRam::new(0x1000).unwrap());
        let snapshot = machine.save_vm_state().unwrap();
        let hash = machine.state_hash().unwrap();
        machine.devices.msr_diagnostics_remaining = 0;
        assert_eq!(machine.save_vm_state().unwrap(), snapshot);
        assert_eq!(machine.state_hash().unwrap(), hash);
        machine.restore_vm_state(&snapshot).unwrap();
        assert_eq!(machine.devices.msr_diagnostics_remaining, 0);
        assert_eq!(machine.state_hash().unwrap(), hash);
    }

    fn canonical_xsave_image() -> Vec<u8> {
        let mut image = vec![0; 576];
        image[0..2].copy_from_slice(&0x037Fu16.to_le_bytes());
        image[24..28].copy_from_slice(&0x1F80u32.to_le_bytes());
        image[28..32].copy_from_slice(&0x0000FFFFu32.to_le_bytes());
        image[512..520].copy_from_slice(&3u64.to_le_bytes());
        vmm_backend::arch::x86::canonicalize_xsave(&mut image);
        image
    }

    fn xsave_state(restore_bv: Option<u64>) -> VcpuState {
        VcpuState {
            xsave: canonical_xsave_image(),
            xsave_restore_bv: restore_bv,
            ..Default::default()
        }
    }

    #[test]
    fn xsave_restore_provenance_is_an_optional_identity_suffix() {
        let legacy = encode_vcpu_state(&xsave_state(None));
        let with_zero = encode_vcpu_state(&xsave_state(Some(0)));
        let with_three = encode_vcpu_state(&xsave_state(Some(3)));
        let with_two = encode_vcpu_state(&xsave_state(Some(2)));

        assert!(with_zero.starts_with(&legacy));
        assert!(with_three.starts_with(&legacy));
        assert_eq!(with_zero.len(), legacy.len() + 12);
        assert_eq!(with_three.len(), legacy.len() + 12);
        assert_eq!(with_two.len(), legacy.len() + 12);
        assert_ne!(with_zero, with_two);
        assert_ne!(with_zero, with_three);
        assert_ne!(with_three, with_two);
    }

    #[test]
    fn host_core_class_binds_the_contract_and_not_the_vcpu_identity() {
        use vmm_backend::HostCoreClass::{Efficiency, Performance};
        let base = contract::contract_hash();
        let p = bind_host_core_class(base, Some(Performance));
        let e = bind_host_core_class(base, Some(Efficiency));
        assert_eq!(bind_host_core_class(base, None), base);
        assert_ne!(p, e);
        assert_ne!(p, base);
        assert_ne!(e, base);

        let mut state = xsave_state(None);
        let unreported = encode_vcpu_state(&state);
        state.host_core_class = Some(Performance);
        assert_eq!(encode_vcpu_state(&state), unreported);
        state.host_core_class = Some(Efficiency);
        assert_eq!(encode_vcpu_state(&state), unreported);
    }

    #[test]
    fn mock_host_core_class_binds_restore_but_not_the_state_hash() {
        use vmm_backend::HostCoreClass::{Efficiency, Performance};

        let build = |class| {
            let mut backend = vmm_backend::MockBackend::new().with_host_core_class(class);
            backend
                .set_policy(&vmm_backend::arch::x86::X86Policy::default())
                .unwrap();
            backend.set_state(xsave_state(None));
            let mut vmm = Vmm::new(backend, crate::vmm::GuestRam::new(0x1000).unwrap());
            vmm.wire_snapshot_hashing();
            vmm
        };
        let mut source = build(Performance);
        let mut source_memory = source.guest_memory().to_vec();
        source_memory[0x100] = 0x5a;
        source.restore_guest_memory(&source_memory).unwrap();
        let source_hash = source.state_hash().unwrap();
        let saved = source.save_vm_state().unwrap();
        let saved = vm_state::VmState::decode(&saved.encode().unwrap()).unwrap();
        assert_eq!(
            saved.contract_hash,
            bind_host_core_class(contract::contract_hash(), Some(Performance))
        );
        let memory = source.guest_memory().to_vec();

        let mut same_class = build(Performance);
        same_class.restore_snapshot(&memory, &saved).unwrap();
        assert_eq!(same_class.guest_memory(), &memory);
        assert_eq!(same_class.state_hash().unwrap(), source_hash);

        let mut other_class = build(Efficiency);
        let before_hash = other_class.state_hash().unwrap();
        let before_memory = other_class.guest_memory().to_vec();
        let Err(VmmError::Snapshot(
            refusal @ SnapshotError::HostCoreClassMismatch {
                saved: Some(Performance),
                current: Some(Efficiency),
            },
        )) = other_class.restore_snapshot(&memory, &saved)
        else {
            panic!("a performance-core snapshot must be refused on efficiency cores");
        };
        assert_eq!(
            refusal.to_string(),
            "snapshot was captured on performance cores and this VM runs on efficiency cores; \
             restore it on the core class that captured it"
        );
        assert_eq!(other_class.state_hash().unwrap(), before_hash);
        assert_eq!(other_class.guest_memory(), before_memory);
        other_class.restore_guest_memory(&memory).unwrap();
        assert_eq!(other_class.state_hash().unwrap(), source_hash);
    }

    #[test]
    fn mock_host_cpu_vendor_binds_restore_but_not_the_state_hash() {
        use vmm_backend::HostCpuVendor::{Amd, Intel, Other};

        let build = |vendor| {
            let mut backend = vmm_backend::MockBackend::new().with_host_cpu_vendor(vendor);
            backend
                .set_policy(&vmm_backend::arch::x86::X86Policy::default())
                .unwrap();
            backend.set_state(xsave_state(None));
            let mut vmm = Vmm::new(backend, crate::vmm::GuestRam::new(0x1000).unwrap());
            vmm.wire_snapshot_hashing();
            vmm
        };
        let mut source = build(Intel);
        let mut source_memory = source.guest_memory().to_vec();
        source_memory[0x100] = 0x5a;
        source.restore_guest_memory(&source_memory).unwrap();
        let source_hash = source.state_hash().unwrap();
        let saved = source.save_vm_state().unwrap();
        assert_eq!(saved.host_cpu_vendor, Some(*b"GenuineIntel"));
        let saved = vm_state::VmState::decode(&saved.encode().unwrap()).unwrap();
        assert_eq!(saved.host_cpu_vendor, Some(*b"GenuineIntel"));
        assert_eq!(saved.contract_hash, contract::contract_hash());
        let memory = source.guest_memory().to_vec();

        let mut same_vendor = build(Intel);
        same_vendor.restore_snapshot(&memory, &saved).unwrap();
        assert_eq!(same_vendor.guest_memory(), &memory);
        assert_eq!(same_vendor.state_hash().unwrap(), source_hash);
        assert_eq!(
            same_vendor.save_vm_state().unwrap().host_cpu_vendor,
            Some(*b"GenuineIntel")
        );

        let mut other_vendor = build(Amd);
        let before_hash = other_vendor.state_hash().unwrap();
        let before_memory = other_vendor.guest_memory().to_vec();
        let before_snapshot = other_vendor.save_vm_state().unwrap();
        let Err(VmmError::Snapshot(
            refusal @ SnapshotError::HostCpuVendorMismatch {
                saved: Some(Intel),
                current: Some(Amd),
            },
        )) = other_vendor.restore_snapshot(&memory, &saved)
        else {
            panic!("an Intel snapshot must be refused on an AMD host");
        };
        assert_eq!(
            refusal.to_string(),
            "snapshot was captured on an Intel host and this VM runs on an AMD host; \
             restore it on a host of the CPU vendor that captured it"
        );
        assert_eq!(other_vendor.state_hash().unwrap(), before_hash);
        assert_eq!(other_vendor.guest_memory(), before_memory);
        assert_eq!(other_vendor.save_vm_state().unwrap(), before_snapshot);
        other_vendor
            .restore_snapshot(&before_memory, &before_snapshot)
            .unwrap();
        assert_eq!(other_vendor.state_hash().unwrap(), before_hash);
        other_vendor.restore_guest_memory(&memory).unwrap();
        assert_eq!(other_vendor.state_hash().unwrap(), source_hash);

        let mut unrecorded = saved.clone();
        unrecorded.host_cpu_vendor = None;
        let mut hygon = build(Other(*b"HygonGenuine"));
        let hygon_hash = hygon.state_hash().unwrap();
        for (snapshot, message) in [
            (
                &saved,
                "snapshot was captured on an Intel host and this VM runs on a host with CPU \
                 vendor \"HygonGenuine\"; restore it on a host of the CPU vendor that captured it",
            ),
            (
                &unrecorded,
                "snapshot was captured on a host that reports no CPU vendor and this VM runs on \
                 a host with CPU vendor \"HygonGenuine\"; restore it on a host of the CPU vendor \
                 that captured it",
            ),
        ] {
            let Err(VmmError::Snapshot(refusal @ SnapshotError::HostCpuVendorMismatch { .. })) =
                hygon.restore_snapshot(&memory, snapshot)
            else {
                panic!("a snapshot from another vendor must be refused");
            };
            assert_eq!(refusal.to_string(), message);
            assert_eq!(hygon.state_hash().unwrap(), hygon_hash);
        }
    }

    #[test]
    fn nested_state_binds_raw_and_snapshot_identity_and_requires_the_contract() {
        let mut state = xsave_state(None);
        let ordinary = encode_vcpu_state(&state);
        let mut bytes = vec![0; 128];
        bytes[4..8].copy_from_slice(&128_u32.to_le_bytes());
        bytes[8..24].fill(0xff);
        state.nested_state = Some(bytes.clone());
        let encoded = encode_vcpu_state(&state);
        assert!(encoded.starts_with(&ordinary));
        assert_ne!(encoded, ordinary);
        state.nested_state.as_mut().unwrap()[8..16].copy_from_slice(&0x3000_u64.to_le_bytes());
        assert_ne!(encode_vcpu_state(&state), encoded);
        let mut components = Vec::new();
        vcpu_components(&state, &mut components);
        assert!(components.iter().any(|(name, _)| *name == "nested-state"));

        let mut backend = vmm_backend::MockBackend::new();
        backend.set_state(state);
        let mut vmm = Vmm::new(backend, crate::vmm::GuestRam::new(0x1000).unwrap());
        let snapshot = vmm.save_vm_state().unwrap();
        assert_eq!(
            vm_state::VmState::decode(&snapshot.encode().unwrap()).unwrap(),
            snapshot
        );
        let before = vmm.state_hash().unwrap();
        assert!(vmm.restore_vm_state(&snapshot).is_err());
        assert_eq!(before, vmm.state_hash().unwrap());
        bytes[0] = 1;
        vmm.backend_mut().set_state(VcpuState {
            nested_state: Some(bytes),
            ..Default::default()
        });
        assert!(vmm.save_vm_state().is_err());
    }
}
