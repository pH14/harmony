// SPDX-License-Identifier: AGPL-3.0-or-later

pub mod bringup;
pub mod contract;
pub mod devices;
pub mod dispatch;
pub mod entry;
pub mod linux_loader;
pub mod records;

#[cfg(all(test, target_os = "linux", target_arch = "x86_64", not(miri)))]
mod logical_identity_live_tests;

use control_proto::RegsView;
use vm_state::VmState;
use vmm_backend::{Backend, Exit, Gpa, X86, X86Exit};

pub use dispatch::{X86Devices, contract_vclock_config};

use crate::vendor::x86::linux_loader::{LAPIC_MMIO_PAGE, LAPIC_MMIO_PAGE_LEN};
use crate::vendor::{SnapshotHashParts, Vendor};
use crate::vmm::{Step, Vmm, VmmError};

impl Vendor for X86 {
    type Devices = X86Devices;
    type RestorePrep = dispatch::X86RestorePrep;
    type Snapshot = VmState;

    fn new_devices() -> Self::Devices {
        X86Devices::new()
    }

    fn mmio_holes() -> &'static [(u64, u64)] {
        &[(LAPIC_MMIO_PAGE, LAPIC_MMIO_PAGE_LEN)]
    }

    fn dispatch_arch<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
        exit: X86Exit,
    ) -> Result<Step, VmmError> {
        match exit {
            X86Exit::Io {
                port,
                size,
                write: Some(v),
            } => vmm.dispatch_out(port, size, v),
            X86Exit::Io {
                port,
                size,
                write: None,
            } => vmm.dispatch_in(port, size),
            X86Exit::Rdmsr { index } => vmm.dispatch_rdmsr(index),
            X86Exit::Wrmsr { index, value } => vmm.dispatch_wrmsr(index, value),
            X86Exit::Cpuid { leaf, subleaf } => vmm.dispatch_cpuid(leaf, subleaf),
        }
    }

    fn dispatch_mmio<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
        gpa: Gpa,
        size: u8,
        write: Option<u64>,
    ) -> Result<Step, VmmError> {
        vmm.dispatch_mmio(gpa, size, write)
    }

    fn finish_exit<B: Backend<A = Self>>(vmm: &mut Vmm<B>) -> Result<Option<Exit<Self>>, VmmError> {
        if !vmm.completion_staged {
            return Ok(None);
        }
        Ok(vmm.backend.finish_exit()?)
    }

    fn is_doorbell_exit(exit: &Exit<Self>) -> bool {
        matches!(
            exit,
            Exit::Arch(X86Exit::Io {
                port: dispatch::DOORBELL_PORT,
                size: 4,
                write: Some(_),
            })
        )
    }

    fn normalize_virtual_time_exit(
        exit: &vmm_backend::Exit<Self>,
    ) -> Option<(crate::virtual_time::NormalizedEventClass, Vec<u8>)> {
        Some(dispatch::normalize_virtual_time_exit_x86(exit))
    }

    fn post_exit<B: Backend<A = Self>>(vmm: &mut Vmm<B>) -> Result<(), VmmError> {
        vmm.service_lapic_timer_due()
    }

    fn service_pending_irqs<B: Backend<A = Self>>(vmm: &mut Vmm<B>) -> Result<(), VmmError> {
        vmm.service_pending_irqs()
    }

    fn complete_irq_delivery<B: Backend<A = Self>>(vmm: &mut Vmm<B>) {
        vmm.complete_irq_delivery();
    }

    fn guest_interruptible<B: Backend<A = Self>>(vmm: &mut Vmm<B>) -> Result<bool, VmmError> {
        Ok(vmm.backend_mut().read_x86_regs()?.rflags & dispatch::RFLAGS_IF != 0)
    }

    fn pending_deliverable_interrupt<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
    ) -> Result<bool, VmmError> {
        Ok(vmm
            .devices()
            .lapic
            .as_ref()
            .is_some_and(|l| l.peek_interrupt().is_some())
            || vmm.pending_serial_vector().is_some())
    }

    fn next_timer_deadline_vns<B: Backend<A = Self>>(vmm: &Vmm<B>) -> Option<u64> {
        vmm.devices().lapic.as_ref()?.next_timer_deadline()
    }

    fn coverage_callback_vns() -> u64 {
        contract::virtual_time_timing().coverage_callback_vns
    }

    fn clockevent_trace_schedule<B: Backend<A = Self>>(vmm: &Vmm<B>) -> Option<(u64, u32)> {
        let lapic = vmm.devices().lapic.as_ref()?;
        Some((
            lapic.next_timer_deadline()?,
            u32::from(lapic.timer_vector()),
        ))
    }

    fn restored_clockevent_trace_schedule_present<B: Backend<A = Self>>(
        vmm: &Vmm<B>,
        prep: &Self::RestorePrep,
    ) -> bool {
        vmm.restored_clockevent_trace_schedule_present_x86(prep)
    }

    fn deliverable_timer_deadline_vns<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
    ) -> Result<Option<u64>, VmmError> {
        Ok(vmm.devices().lapic.as_ref().and_then(|lapic| {
            lapic
                .next_timer_deadline()
                .filter(|_| lapic.armed_timer_deliverable())
        }))
    }

    fn has_pending_guest_interrupt<B: Backend<A = Self>>(
        vmm: &mut Vmm<B>,
    ) -> Result<bool, VmmError> {
        vmm.has_pending_guest_interrupt_x86()
    }

    fn serial_capture(devices: &Self::Devices) -> &[u8] {
        devices.uart.capture()
    }

    fn inject_serial_input(devices: &mut Self::Devices, bytes: &[u8]) {
        devices.uart.inject_input(bytes);
    }

    fn logical_identity_vcpu(
        vcpu: &vmm_backend::VcpuState,
    ) -> Result<vmm_backend::VcpuState, VmmError> {
        let mut projected = vcpu.clone();
        if let Ok(restore_bv) =
            vmm_backend::logical_xsave_restore_bv(&vcpu.xsave, vcpu.xsave_restore_bv)
        {
            projected.xsave_restore_bv = restore_bv;
        }
        projected.host_core_class = None;
        projected.host_cpu_vendor = None;
        Ok(projected)
    }

    fn encode_vcpu_chunk(vcpu: &vmm_backend::VcpuState) -> Vec<u8> {
        dispatch::encode_vcpu_state(vcpu)
    }

    fn encode_device_state(devices: &Self::Devices) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(devices.uart.shadow_regs());
        v.push(u8::from(devices.uart.dlab()));
        v.push(devices.uart.dlm());
        let input = devices.uart.pending_input();
        v.extend_from_slice(&(input.len() as u64).to_le_bytes());
        v.extend_from_slice(&input);
        v
    }

    fn hash_device_chunks(
        _vcpu: &vmm_backend::VcpuState,
        devices: &Self::Devices,
        out: &mut Vec<u8>,
    ) {
        if let Some(lapic) = &devices.lapic {
            crate::vmm::put_chunk(
                out,
                b"LAPC",
                &dispatch::encode_lapic_state(&lapic.snapshot()),
            );
        }
        if let Some(legacy) = &devices.legacy {
            let mut legy = legacy.config_address().to_le_bytes().to_vec();
            legy.extend_from_slice(&legacy.pic_imr());
            crate::vmm::put_chunk(out, b"LEGY", &legy);
        }
    }

    fn project_snapshot_hash_parts(snapshot: &VmState) -> Result<SnapshotHashParts, VmmError> {
        let state = records::decode_device_blob(&snapshot.devices.0)?;
        let mut device = state.uart.regs.to_vec();
        device.push(u8::from(state.uart.dlab));
        device.push(state.uart.dlm);
        device.extend_from_slice(&(state.uart.input.len() as u64).to_le_bytes());
        device.extend_from_slice(&state.uart.input);
        let mut vendor_chunks = Vec::new();
        if let Some(lapic) = &state.lapic {
            crate::vmm::put_chunk(
                &mut vendor_chunks,
                b"LAPC",
                &dispatch::encode_lapic_state(lapic),
            );
        }
        if let Some(legacy) = state.legacy {
            let mut bytes = legacy.config_address.to_le_bytes().to_vec();
            bytes.extend_from_slice(&[legacy.master_imr, legacy.slave_imr]);
            crate::vmm::put_chunk(&mut vendor_chunks, b"LEGY", &bytes);
        }
        Ok(SnapshotHashParts {
            doorbell: None,
            serial: state.uart.capture,
            device,
            vendor_chunks,
            clock_offset: state.tsc_adjust,
            pvclock: state.pvclock,
        })
    }

    fn project_logical_snapshot<B: Backend<A = Self>>(
        vmm: &Vmm<B>,
        snapshot: &mut VmState,
        vcpu: &vmm_backend::VcpuState,
    ) {
        records::fill_vcpu_state(snapshot, vcpu);
        snapshot.contract_hash = vmm.contract_hash_for_class_x86(None);
    }

    fn regs_view(vcpu: &vmm_backend::VcpuState) -> RegsView {
        let r = &vcpu.regs;
        RegsView {
            version: RegsView::VERSION,
            gpr: [
                r.rax, r.rbx, r.rcx, r.rdx, r.rsi, r.rdi, r.rbp, r.rsp, r.r8, r.r9, r.r10, r.r11,
                r.r12, r.r13, r.r14, r.r15,
            ],
            rip: r.rip,
            rflags: r.rflags,
            seg: [
                vcpu.sregs.cs.selector,
                vcpu.sregs.ss.selector,
                vcpu.sregs.ds.selector,
                vcpu.sregs.es.selector,
                vcpu.sregs.fs.selector,
                vcpu.sregs.gs.selector,
            ],
            cr0: vcpu.sregs.cr0,
            cr3: vcpu.sregs.cr3,
            cr4: vcpu.sregs.cr4,
            moment: control_proto::Moment(0),
            vtime: 0,
        }
    }

    fn vcpu_components(vcpu: &vmm_backend::VcpuState, out: &mut Vec<(&'static str, [u8; 32])>) {
        dispatch::vcpu_components(vcpu, out);
    }

    fn vcpu_has_inflight_injection(vcpu: &vmm_backend::VcpuState) -> bool {
        records::has_inflight_injection(&vcpu.events)
    }

    fn vcpu_has_active_injection(vcpu: &vmm_backend::VcpuState) -> bool {
        records::has_active_event_injection(&vcpu.events)
    }

    fn check_sealable_vcpu(vcpu: &vmm_backend::VcpuState) -> Result<(), VmmError> {
        if let Some(bytes) = &vcpu.nested_state {
            vmm_backend::arch::x86::validate_nested_state(
                bytes,
                vmm_backend::arch::x86::VMX_NESTED_MAX_LEN,
            )?;
        }

        match records::unrepresentable_state(vcpu) {
            Some(reason) => Err(VmmError::ContractViolation(format!(
                "save_vm_state: {reason}"
            ))),
            None => Ok(()),
        }
    }

    fn check_long_mode_vcpu(vcpu: &vmm_backend::VcpuState) -> Result<(), VmmError> {
        let s = &vcpu.sregs;
        if s.cr0 & (1 << 31) == 0 || s.cr4 & (1 << 5) == 0 || s.efer & (1 << 10) == 0 {
            return Err(VmmError::ContractViolation(
                "controlled x86 Linux requires active long-mode paging (CR0.PG, CR4.PAE, EFER.LMA); legacy 32-bit paging is unsupported".to_string(),
            ));
        }
        Ok(())
    }

    fn build_vm_state<B: Backend<A = Self>>(
        vmm: &Vmm<B>,
        vcpu: &vmm_backend::VcpuState,
    ) -> VmState {
        vmm.build_vm_state(vcpu)
    }

    fn validate_restore<B: Backend<A = Self>>(
        vmm: &Vmm<B>,
        s: &VmState,
    ) -> Result<(vmm_backend::VcpuState, u64, Self::RestorePrep), VmmError> {
        vmm.validate_restore_x86(s)
    }

    fn commit_restore<B: Backend<A = Self>>(vmm: &mut Vmm<B>, prep: Self::RestorePrep) {
        vmm.commit_restore_x86(prep);
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn doorbell_classifier_accepts_only_the_exact_out() {
        let ring = Exit::Arch(X86Exit::Io {
            port: dispatch::DOORBELL_PORT,
            size: 4,
            write: Some(7),
        });
        assert!(<X86 as Vendor>::is_doorbell_exit(&ring));
        for exit in [
            Exit::Arch(X86Exit::Io {
                port: dispatch::DOORBELL_PORT,
                size: 1,
                write: Some(7),
            }),
            Exit::Arch(X86Exit::Io {
                port: dispatch::DOORBELL_PORT,
                size: 4,
                write: None,
            }),
            Exit::Arch(X86Exit::Io {
                port: dispatch::DOORBELL_PORT.wrapping_add(1),
                size: 4,
                write: Some(7),
            }),
        ] {
            assert!(!<X86 as Vendor>::is_doorbell_exit(&exit));
        }
    }
}
