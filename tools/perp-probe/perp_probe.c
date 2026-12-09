// perp-probe: report what this Mac's chip and Hypervisor.framework support.
//
// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0
//
// Perpendiculars never decides features by chip name. This tool prints the
// facts the app will use at runtime, so we can compare chips and macOS
// versions. Build and run with ./build.sh (needs the Xcode command-line tools).
//
// Functions newer than macOS 13 are looked up with dlsym, so the tool builds
// with any recent SDK and simply reports "not available" on older systems.

#include <Hypervisor/Hypervisor.h>
#include <dlfcn.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <sys/sysctl.h>

static void print_sysctl_string(const char *label, const char *name) {
    char buf[256];
    size_t len = sizeof(buf);
    if (sysctlbyname(name, buf, &len, NULL, 0) == 0) {
        printf("%-34s %s\n", label, buf);
    } else {
        printf("%-34s (unavailable)\n", label);
    }
}

static int64_t sysctl_int(const char *name, bool *ok) {
    int64_t value = 0;
    size_t len = sizeof(value);
    *ok = sysctlbyname(name, &value, &len, NULL, 0) == 0;
    if (*ok && len == sizeof(int32_t)) {
        int32_t v32;
        memcpy(&v32, &value, sizeof(v32));
        value = v32;
    }
    return value;
}

static void print_sysctl_int(const char *label, const char *name) {
    bool ok;
    int64_t v = sysctl_int(name, &ok);
    if (ok) {
        printf("%-34s %" PRId64 "\n", label, v);
    } else {
        printf("%-34s (unavailable)\n", label);
    }
}

// CPU features that matter for a Windows 11 ARM64 guest or for performance.
static const char *kFeatures[] = {
    "FEAT_LSE",  "FEAT_LSE2", "FEAT_CRC32", "FEAT_SHA256", "FEAT_SHA512",
    "FEAT_SHA3", "FEAT_AES",  "FEAT_PMULL", "FEAT_DotProd", "FEAT_FP16",
    "FEAT_FHM",  "FEAT_BF16", "FEAT_I8MM",  "FEAT_RDM",   "FEAT_JSCVT",
    "FEAT_FCMA", "FEAT_LRCPC", "FEAT_LRCPC2", "FEAT_DPB", "FEAT_DPB2",
    "FEAT_BTI",  "FEAT_SB",   "FEAT_SSBS",  "FEAT_ECV",   "FEAT_AFP",
    "FEAT_RPRES", "FEAT_EBF16", "FEAT_SME", "FEAT_SME2",
};

typedef hv_return_t (*get_ipa_fn)(uint32_t *);
typedef hv_return_t (*get_bool_fn)(bool *);

static const char *hv_status(hv_return_t r) {
    switch (r) {
    case HV_SUCCESS: return "ok";
    case HV_ERROR: return "error";
    case HV_BUSY: return "busy";
    case HV_BAD_ARGUMENT: return "bad argument";
    case HV_NO_RESOURCES: return "no resources";
    case HV_NO_DEVICE: return "no device";
    case HV_DENIED: return "denied (missing com.apple.security.hypervisor entitlement?)";
    case HV_UNSUPPORTED: return "unsupported";
    default: return "unknown";
    }
}

static void print_guest_id_regs(void) {
    hv_return_t r = hv_vm_create(NULL);
    printf("%-34s %s\n", "hv_vm_create", hv_status(r));
    if (r != HV_SUCCESS) {
        return;
    }

    hv_vcpu_t vcpu;
    hv_vcpu_exit_t *exit_info = NULL;
    r = hv_vcpu_create(&vcpu, &exit_info, NULL);
    printf("%-34s %s\n", "hv_vcpu_create", hv_status(r));
    if (r == HV_SUCCESS) {
        struct { const char *name; hv_sys_reg_t reg; } regs[] = {
            {"ID_AA64PFR0_EL1", HV_SYS_REG_ID_AA64PFR0_EL1},
            {"ID_AA64PFR1_EL1", HV_SYS_REG_ID_AA64PFR1_EL1},
            {"ID_AA64ISAR0_EL1", HV_SYS_REG_ID_AA64ISAR0_EL1},
            {"ID_AA64ISAR1_EL1", HV_SYS_REG_ID_AA64ISAR1_EL1},
            {"ID_AA64MMFR0_EL1", HV_SYS_REG_ID_AA64MMFR0_EL1},
            {"ID_AA64MMFR1_EL1", HV_SYS_REG_ID_AA64MMFR1_EL1},
            {"ID_AA64MMFR2_EL1", HV_SYS_REG_ID_AA64MMFR2_EL1},
            {"ID_AA64DFR0_EL1", HV_SYS_REG_ID_AA64DFR0_EL1},
        };
        for (size_t i = 0; i < sizeof(regs) / sizeof(regs[0]); i++) {
            uint64_t value = 0;
            hv_return_t rr = hv_vcpu_get_sys_reg(vcpu, regs[i].reg, &value);
            if (rr == HV_SUCCESS) {
                printf("  guest %-28s 0x%016" PRIx64 "\n", regs[i].name, value);
            } else {
                printf("  guest %-28s %s\n", regs[i].name, hv_status(rr));
            }
        }
        hv_vcpu_destroy(vcpu);
    }
    hv_vm_destroy();
}

int main(void) {
    printf("== Host ==\n");
    print_sysctl_string("CPU", "machdep.cpu.brand_string");
    print_sysctl_string("Model", "hw.model");
    print_sysctl_string("macOS", "kern.osproductversion");
    print_sysctl_string("Build", "kern.osversion");
    bool ok;
    int64_t mem = sysctl_int("hw.memsize", &ok);
    if (ok) {
        printf("%-34s %" PRId64 " GB\n", "Memory", mem / (1024 * 1024 * 1024));
    }
    print_sysctl_int("Performance cores", "hw.perflevel0.physicalcpu");
    print_sysctl_int("Efficiency cores", "hw.perflevel1.physicalcpu");
    print_sysctl_int("Page size (bytes)", "hw.pagesize");
    print_sysctl_int("Hypervisor support (kern.hv_support)", "kern.hv_support");

    printf("\n== CPU features (hw.optional.arm.*) ==\n");
    for (size_t i = 0; i < sizeof(kFeatures) / sizeof(kFeatures[0]); i++) {
        char name[64];
        snprintf(name, sizeof(name), "hw.optional.arm.%s", kFeatures[i]);
        int64_t v = sysctl_int(name, &ok);
        printf("%-34s %s\n", kFeatures[i], ok ? (v ? "yes" : "no") : "(unknown)");
    }

    printf("\n== Hypervisor.framework ==\n");
    get_ipa_fn max_ipa = (get_ipa_fn)dlsym(RTLD_DEFAULT, "hv_vm_config_get_max_ipa_size");
    get_ipa_fn default_ipa = (get_ipa_fn)dlsym(RTLD_DEFAULT, "hv_vm_config_get_default_ipa_size");
    uint32_t bits = 0;
    if (max_ipa && max_ipa(&bits) == HV_SUCCESS) {
        printf("%-34s %u bits (%llu GB guest address space)\n", "Max IPA size", bits,
               (1ULL << bits) >> 30);
    } else {
        printf("%-34s (not available, needs macOS 13+)\n", "Max IPA size");
    }
    if (default_ipa && default_ipa(&bits) == HV_SUCCESS) {
        printf("%-34s %u bits\n", "Default IPA size", bits);
    }

    get_bool_fn el2 = (get_bool_fn)dlsym(RTLD_DEFAULT, "hv_vm_config_get_el2_supported");
    bool el2_supported = false;
    if (el2 && el2(&el2_supported) == HV_SUCCESS) {
        printf("%-34s %s\n", "Nested virtualization (EL2)", el2_supported ? "yes" : "no");
    } else {
        printf("%-34s (API not available, needs macOS 15+)\n", "Nested virtualization (EL2)");
    }

    printf("%-34s %s\n", "In-kernel GICv3 (hv_gic_create)",
           dlsym(RTLD_DEFAULT, "hv_gic_create") ? "available" : "not available (needs macOS 15+)");

    printf("\n== Guest-visible CPU ID registers ==\n");
    print_guest_id_regs();
    return 0;
}
