//! Windows' per-process security settings; macOS has none of them.

use crate::Result;
use crate::control::ProcessHandle;
/// Task Manager's "UAC virtualization": whether file and registry writes
/// the process may not make are redirected to per-user copies.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum UacVirtualization {
    /// The token does not allow it, as for services and elevated or
    /// manifested programs.
    NotAllowed,
    Disabled,
    Enabled,
}

impl UacVirtualization {
    /// From the token's `TokenVirtualizationAllowed` and
    /// `TokenVirtualizationEnabled` values.
    pub fn decode(allowed: u32, enabled: u32) -> Self {
        match (allowed != 0, enabled != 0) {
            (false, _) => Self::NotAllowed,
            (true, false) => Self::Disabled,
            (true, true) => Self::Enabled,
        }
    }
}

/// Task Manager's "Hardware-enforced Stack Protection".
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum StackProtection {
    Disabled,
    /// Enforced for modules marked compatible with shadow stacks.
    CompatibleModules {
        audit: bool,
    },
    /// Enforced for all modules (strict mode).
    AllModules {
        audit: bool,
    },
}

impl StackProtection {
    /// From `PROCESS_MITIGATION_USER_SHADOW_STACK_POLICY.Flags`: bit 0
    /// EnableUserShadowStack, bit 1 AuditUserShadowStack, bit 4
    /// EnableUserShadowStackStrictMode.
    pub fn decode(flags: u32) -> Self {
        let enabled = flags & 1 != 0;
        let audit = flags & 2 != 0;
        let strict = flags & 0x10 != 0;
        if !enabled && !audit {
            return Self::Disabled;
        }
        // Audit mode reports what enforcing would block, without blocking.
        let audit = !enabled;
        if strict {
            Self::AllModules { audit }
        } else {
            Self::CompatibleModules { audit }
        }
    }
}

/// The Enable bit of `PROCESS_MITIGATION_DEP_POLICY.Flags`.
pub fn dep_enabled_from(flags: u32) -> bool {
    flags & 1 != 0
}

impl ProcessHandle {
    /// UAC virtualization of the process's token. Needs `Access::QUERY`.
    pub fn uac_virtualization(&self) -> Result<UacVirtualization> {
        Err(crate::unsupported())
    }

    /// Whether Data Execution Prevention applies. Always on for native
    /// 64-bit processes; a 32-bit (WOW64) process's policy is read, which
    /// needs `Access::QUERY_INFORMATION`.
    pub fn dep_enabled(&self) -> Result<bool> {
        Err(crate::unsupported())
    }

    /// Hardware-enforced stack protection. Needs
    /// `Access::QUERY_INFORMATION`; fails before Windows 10 2004.
    pub fn stack_protection(&self) -> Result<StackProtection> {
        Err(crate::unsupported())
    }
}
