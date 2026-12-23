/*
 * Hyper-V's interface under TCG (see hv-tcg.c).
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */
#ifndef HV_TCG_H
#define HV_TCG_H

/* The VMBus is there: the interface is offered from now on. */
void hv_tcg_enable(void);
/* Each returns whether the MSR or leaf is Hyper-V's. */
bool hv_tcg_wrmsr(CPUX86State *env, uint32_t msr, uint64_t val);
bool hv_tcg_rdmsr(CPUX86State *env, uint32_t msr, uint64_t *val);
bool hv_tcg_cpuid(uint32_t leaf, uint32_t *eax, uint32_t *ebx, uint32_t *ecx, uint32_t *edx);
/* The vector of a synthetic interrupt source, unless it is masked. */
bool hv_tcg_sint(CPUState *cs, uint32_t sint, uint8_t *vector);
uint8_t hv_tcg_apic_id(CPUState *cs);
/* The guest is done with a message (in hyperv.c). */
void hyperv_tcg_eom(CPUState *cs);

#endif
