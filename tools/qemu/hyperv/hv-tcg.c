/*
 * Hyper-V's hypervisor interface without KVM: just enough of it (CPUID
 * leaves, synthetic MSRs, the two VMBus hypercalls, the synthetic
 * interrupt controller) for QEMU's own VMBus to run under TCG, to test
 * justOS's hyperv driver.
 *
 * What a real Hyper-V would refuse, or not deliver, is reported on stderr
 * with a "hyperv:" prefix.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */
#include "qemu/osdep.h"
#include "qemu/main-loop.h"
#include "qemu/timer.h"
#include "qemu/error-report.h"
#include "cpu.h"
#include "exec/address-spaces.h"
#include "exec/ioport.h"
#include "sysemu/sysemu.h"
#include "sysemu/reset.h"
#include "sysemu/kvm.h"
#include "hw/hyperv/hyperv.h"
#include "target/i386/kvm/hyperv-proto.h"
#include "hv-tcg.h"

/* The hypercall page is "out 0xF7, al; ret". */
#define HCALL_PORT 0xF7
static const uint8_t hcall_code[] = { 0xE6, HCALL_PORT, 0xC3 };

static bool active;
/* Partition-wide, unlike the rest. */
static uint64_t guest_os_id, hypercall_msr;

static void sync_synic(CPUState *cs, run_on_cpu_data data)
{
    CPUX86State *env = &X86_CPU(cs)->env;
    uint64_t msg = env->msr_hv_synic_msg_page, evt = env->msr_hv_synic_evt_page;

    qemu_mutex_lock_iothread();
    hyperv_synic_update(cs, env->msr_hv_synic_control & HV_SYNIC_ENABLE,
                        msg & HV_SIMP_ENABLE ? msg & TARGET_PAGE_MASK : 0,
                        evt & HV_SIEFP_ENABLE ? evt & TARGET_PAGE_MASK : 0);
    qemu_mutex_unlock_iothread();
}

bool hv_tcg_wrmsr(CPUX86State *env, uint32_t msr, uint64_t val)
{
    CPUState *cs = env_cpu(env);

    if (!active || msr < 0x40000000 || msr > 0x400000FF) {
        return false;
    }
    switch (msr) {
    case HV_X64_MSR_GUEST_OS_ID:
        guest_os_id = val;
        if (!val) {
            hypercall_msr &= ~1ull;
        }
        break;
    case HV_X64_MSR_HYPERCALL:
        if ((val & 1) && !guest_os_id) {
            error_report("hyperv: hypercall page enabled before the guest OS id is set");
            break;
        }
        hypercall_msr = val;
        if (val & 1) {
            qemu_mutex_lock_iothread();
            cpu_physical_memory_write(val & TARGET_PAGE_MASK, hcall_code, sizeof(hcall_code));
            qemu_mutex_unlock_iothread();
        }
        break;
    case HV_X64_MSR_SCONTROL:
        env->msr_hv_synic_control = val;
        async_safe_run_on_cpu(cs, sync_synic, RUN_ON_CPU_NULL);
        break;
    case HV_X64_MSR_SIEFP:
        env->msr_hv_synic_evt_page = val;
        async_safe_run_on_cpu(cs, sync_synic, RUN_ON_CPU_NULL);
        break;
    case HV_X64_MSR_SIMP:
        env->msr_hv_synic_msg_page = val;
        async_safe_run_on_cpu(cs, sync_synic, RUN_ON_CPU_NULL);
        break;
    case HV_X64_MSR_EOM:
        qemu_mutex_lock_iothread();
        hyperv_tcg_eom(cs);
        qemu_mutex_unlock_iothread();
        break;
    case HV_X64_MSR_SINT0 ... HV_X64_MSR_SINT15:
        if (!(val & HV_SINT_MASKED) && (val & 0xFF) < 16) {
            error_report("hyperv: SINT%u unmasked with vector %u", msr - HV_X64_MSR_SINT0,
                         (unsigned)(val & 0xFF));
            break;
        }
        if (val & HV_SINT_AUTO_EOI) {
            error_report("hyperv: AutoEOI is deprecated and not modelled");
        }
        env->msr_hv_synic_sint[msr - HV_X64_MSR_SINT0] = val;
        break;
    default:
        error_report("hyperv: write of unknown MSR %x: #GP on the real one", msr);
        break;
    }
    return true;
}

bool hv_tcg_rdmsr(CPUX86State *env, uint32_t msr, uint64_t *val)
{
    if (!active || msr < 0x40000000 || msr > 0x400000FF) {
        return false;
    }
    *val = 0;
    switch (msr) {
    case HV_X64_MSR_GUEST_OS_ID:
        *val = guest_os_id;
        break;
    case HV_X64_MSR_HYPERCALL:
        *val = hypercall_msr;
        break;
    case HV_X64_MSR_VP_INDEX:
        *val = hyperv_vp_index(env_cpu(env));
        break;
    case HV_X64_MSR_TIME_REF_COUNT:
        *val = qemu_clock_get_ns(QEMU_CLOCK_VIRTUAL) / 100;
        break;
    case HV_X64_MSR_TSC_FREQUENCY:
    case HV_X64_MSR_APIC_FREQUENCY:
        *val = 1000000000;
        break;
    case HV_X64_MSR_SCONTROL:
        *val = env->msr_hv_synic_control;
        break;
    case HV_X64_MSR_SVERSION:
        *val = 1;
        break;
    case HV_X64_MSR_SIEFP:
        *val = env->msr_hv_synic_evt_page;
        break;
    case HV_X64_MSR_SIMP:
        *val = env->msr_hv_synic_msg_page;
        break;
    case HV_X64_MSR_SINT0 ... HV_X64_MSR_SINT15:
        *val = env->msr_hv_synic_sint[msr - HV_X64_MSR_SINT0];
        break;
    default:
        error_report("hyperv: read of unknown MSR %x: #GP on the real one", msr);
        break;
    }
    return true;
}

bool hv_tcg_cpuid(uint32_t leaf, uint32_t *eax, uint32_t *ebx, uint32_t *ecx, uint32_t *edx)
{
    if (!active || leaf < 0x40000000 || leaf > 0x40000005) {
        return false;
    }
    *eax = *ebx = *ecx = *edx = 0;
    switch (leaf) {
    case 0x40000000:
        *eax = 0x40000005;
        *ebx = 0x7263694D; /* "Microsoft Hv" */
        *ecx = 0x666F736F;
        *edx = 0x76482074;
        break;
    case 0x40000001:
        *eax = 0x31237648; /* "Hv#1" */
        break;
    case 0x40000002:
        *eax = 20348;
        *ebx = 10 << 16;
        break;
    case 0x40000003:
        /* time counter, SynIC, hypercall, VP index, frequency MSRs */
        *eax = 0x2 | 0x4 | 0x20 | 0x40 | 0x800;
        *ebx = 0x30; /* post messages, signal events */
        *edx = 1 << 8; /* the frequency MSRs exist */
        break;
    case 0x40000005:
        *eax = 64;
        break;
    }
    return true;
}

static void hcall(void *opaque, hwaddr addr, uint64_t data, unsigned size)
{
    CPUX86State *env;
    uint64_t in;
    bool fast;
    uint16_t ret;

    if (!current_cpu) {
        return;
    }
    env = &X86_CPU(current_cpu)->env;
    if (!(hypercall_msr & 1)) {
        error_report("hyperv: hypercall without the hypercall page");
        return;
    }
    in = env->regs[R_ECX];
    fast = in & HV_HYPERCALL_FAST;
    switch (in & 0xFFFF) {
    case HV_POST_MESSAGE:
        ret = hyperv_hcall_post_message(env->regs[R_EDX], fast);
        break;
    case HV_SIGNAL_EVENT:
        ret = hyperv_hcall_signal_event(env->regs[R_EDX], fast);
        break;
    default:
        ret = HV_STATUS_INVALID_HYPERCALL_CODE;
        break;
    }
    /* The bus takes one message at a time: "wait" is not a mistake. */
    if (ret && ret != HV_STATUS_INSUFFICIENT_BUFFERS) {
        error_report("hyperv: hypercall %" PRIx64 " (%" PRIx64 ") failed: %u", in,
                     (uint64_t)env->regs[R_EDX], ret);
    }
    env->regs[R_EAX] = ret;
}

static uint64_t hcall_read(void *opaque, hwaddr addr, unsigned size)
{
    return ~0ull;
}

static const MemoryRegionOps hcall_ops = {
    .read = hcall_read,
    .write = hcall,
    .impl = { .min_access_size = 1, .max_access_size = 1 },
};

bool hv_tcg_sint(CPUState *cs, uint32_t sint, uint8_t *vector)
{
    uint64_t v = X86_CPU(cs)->env.msr_hv_synic_sint[sint];

    if (v & HV_SINT_MASKED) {
        return false;
    }
    *vector = v;
    return true;
}

uint8_t hv_tcg_apic_id(CPUState *cs)
{
    return X86_CPU(cs)->apic_id;
}

static void reset_bh(void *opaque)
{
    CPUState *cs;

    /* The VMBus has let its routes go by now. */
    CPU_FOREACH(cs) {
        hyperv_synic_reset(cs);
    }
}

static void reset(void *opaque)
{
    CPUState *cs;

    guest_os_id = hypercall_msr = 0;
    CPU_FOREACH(cs) {
        CPUX86State *env = &X86_CPU(cs)->env;

        env->msr_hv_synic_control = 0;
        env->msr_hv_synic_msg_page = env->msr_hv_synic_evt_page = 0;
        for (int i = 0; i < ARRAY_SIZE(env->msr_hv_synic_sint); i++) {
            env->msr_hv_synic_sint[i] = HV_SINT_MASKED;
        }
    }
    aio_bh_schedule_oneshot(qemu_get_aio_context(), reset_bh, NULL);
}

void hv_tcg_enable(void)
{
    static MemoryRegion io;
    CPUState *cs;

    if (kvm_enabled() || active) {
        return;
    }
    active = true;
    CPU_FOREACH(cs) {
        hyperv_synic_add(cs);
    }
    memory_region_init_io(&io, NULL, &hcall_ops, NULL, "hyperv-hypercall", 1);
    memory_region_add_subregion(get_system_io(), HCALL_PORT, &io);
    qemu_register_reset(reset, NULL);
}
