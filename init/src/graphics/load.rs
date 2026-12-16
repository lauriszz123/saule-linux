//! Kernel modules, loaded from the disk: which one a device's ids name
//! (`modules.alias`), what it needs loaded first (`modules.dep`), and the
//! loading itself (`finit_module`, compressed as they are kept).

use std::collections::HashSet;
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// `finit_module`'s flag for a file the kernel decompresses itself.
const COMPRESSED: libc::c_int = 4;

/// The kernel's modules of one release, as `modules_install` laid them
/// out: `<folder>/modules.dep`, `modules.alias`, `kernel/…`.
pub struct Modules {
    folder: PathBuf,
    /// Each module's file, and the files it needs, in `modules.dep`'s
    /// order (the last is loaded first).
    dep: Vec<(String, Vec<String>)>,
    /// Each alias pattern and its module's name.
    alias: Vec<(String, String)>,
}

impl Modules {
    pub fn read(folder: &Path) -> Modules {
        let text = |name: &str| fs::read_to_string(folder.join(name)).unwrap_or_default();
        Modules {
            folder: folder.to_path_buf(),
            dep: parse_dep(&text("modules.dep")),
            alias: parse_alias(&text("modules.alias")),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.dep.is_empty()
    }

    /// The module that drives the device whose `modalias` this is: of
    /// those whose pattern matches, one that names the device before one
    /// that takes any of its maker's (amdgpu takes every AMD chip it has
    /// no entry for, and turns down those radeon drives). Where radeon and
    /// amdgpu both name it (the Radeons of 2012 and 2013, Southern and Sea
    /// Islands), radeon: amdgpu leaves those to radeon unless told not to.
    pub fn for_device(&self, modalias: &str) -> Option<String> {
        let rank = |pattern: &str, module: &str| {
            let named = !pattern.contains("d*sv");
            (named, module == "radeon")
        };
        self.alias
            .iter()
            .filter(|(pattern, _)| matches(pattern, modalias))
            .max_by_key(|(pattern, module)| rank(pattern, module))
            .map(|(_, module)| module.clone())
    }

    /// Load `name` and everything it needs, the needed first. Those
    /// loaded already are passed over.
    pub fn load(&self, name: &str, params: &str, done: &mut HashSet<String>) -> Result<(), String> {
        let Some((file, needs)) = self.dep.iter().find(|(file, _)| module_name(file) == name)
        else {
            return Err(format!("no module {name}"));
        };
        for need in needs.iter().rev() {
            let needed = module_name(need);
            if !done.contains(&needed) {
                insert(&self.folder.join(need), "")
                    .map_err(|error| format!("{needed} (for {name}): {error}"))?;
                done.insert(needed);
            }
        }
        if !done.contains(name) {
            insert(&self.folder.join(file), params).map_err(|error| format!("{name}: {error}"))?;
            done.insert(name.to_string());
        }
        Ok(())
    }
}

/// The modules loaded already, by name (`/proc/modules`).
pub fn loaded() -> HashSet<String> {
    fs::read_to_string("/proc/modules")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split(' ').next())
        .map(String::from)
        .collect()
}

/// Load the module in `path` with `params`. One loaded already is not an
/// error.
pub fn insert(path: &Path, params: &str) -> std::io::Result<()> {
    let file = File::open(path)?;
    let params = std::ffi::CString::new(params)?;
    let flags = if path
        .extension()
        .is_some_and(|e| e == "zst" || e == "xz" || e == "gz")
    {
        COMPRESSED
    } else {
        0
    };
    // SAFETY: an open file, a NUL-terminated string, and flags the kernel
    // checks.
    let result = unsafe {
        libc::syscall(
            libc::SYS_finit_module,
            file.as_raw_fd(),
            params.as_ptr(),
            flags,
        )
    };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EEXIST) {
            return Err(error);
        }
    }
    Ok(())
}

/// Load the module at `path` in a copy of init (`/init module PATH
/// PARAMS`, [`answer`]), not in init itself. A driver whose start fails
/// may take down the process that loaded it: NVIDIA's 580 on a laptop's
/// GeForce 960M did, in the kernel's clean-up after its probe failed, and
/// a process that dies so as the first one stops the machine.
pub fn insert_apart(path: &Path, params: &str) -> Result<(), String> {
    let path_text = path.to_str().ok_or("a module path that is not text")?;
    let status = crate::children::status(
        std::process::Command::new("/init")
            .args(["module", path_text, params])
            .stdin(std::process::Stdio::null()),
    )
    .map_err(|error| error.to_string())?;
    said_by(status.code())
}

/// What a copy of init that loaded a module said by how it ended: its
/// exit code the error number, or no code when it was killed.
fn said_by(code: Option<i32>) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(errno) => Err(std::io::Error::from_raw_os_error(errno).to_string()),
        None => Err(CRASHED.to_string()),
    }
}

/// How a load that took its process down is said.
pub const CRASHED: &str = "the driver crashed as it started";

/// The copy's side of [`insert_apart`]: the module loaded, and the error
/// number it ended with as its exit code.
pub fn answer(path: &Path, params: &str) -> ! {
    let code = match insert(path, params) {
        Ok(()) => 0,
        Err(error) => error.raw_os_error().unwrap_or(libc::EIO).clamp(1, 255),
    };
    std::process::exit(code)
}

/// A module's name from its file: `kernel/…/drm_ttm_helper.ko.zst` is
/// `drm_ttm_helper`. The kernel says `-` in a name as `_`.
pub fn module_name(file: &str) -> String {
    let base = file.rsplit('/').next().unwrap_or(file);
    let base = base.split(".ko").next().unwrap_or(base);
    base.replace('-', "_")
}

fn parse_dep(text: &str) -> Vec<(String, Vec<String>)> {
    text.lines()
        .filter_map(|line| {
            let (file, needs) = line.split_once(':')?;
            Some((
                file.trim().to_string(),
                needs.split_whitespace().map(String::from).collect(),
            ))
        })
        .collect()
}

fn parse_alias(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            match (words.next(), words.next(), words.next()) {
                (Some("alias"), Some(pattern), Some(module)) if pattern.starts_with("pci:") => {
                    Some((pattern.to_string(), module.replace('-', "_")))
                }
                _ => None,
            }
        })
        .collect()
}

/// Whether `text` matches `pattern`, as the shell's: `*` any run of
/// characters, `?` any one.
pub fn matches(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((at, from)) = star {
            i = at + 1;
            j = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    /// How a copy of init that loaded a module ended is what is said.
    #[test]
    fn a_driver_that_crashed_its_loader_is_said_so() {
        assert_eq!(super::said_by(Some(0)), Ok(()));
        assert!(super::said_by(Some(libc::ENODEV)).unwrap_err().contains("No such device"));
        assert_eq!(super::said_by(None), Err(super::CRASHED.to_string()));
    }

    use super::*;

    const ALIAS: &str = "\
alias pci:v00001002d*sv*sd*bc03sc00i00 amdgpu
alias pci:v00001002d00006798sv*sd*bc*sc*i* radeon
alias pci:v00001002d00006798sv*sd*bc*sc*i* amdgpu
alias pci:v00001002d0000731Fsv*sd*bc*sc*i* amdgpu
alias pci:v000010DEd*sv*sd*bc03sc*i* nouveau
alias usb:v0BDAp8153d*dc*dsc*dp*ic*isc*ip*in* r8152
";

    fn modules() -> Modules {
        Modules {
            folder: PathBuf::from("/nowhere"),
            dep: parse_dep(
                "kernel/drivers/gpu/drm/drm_exec.ko.zst:\n\
                 kernel/drivers/gpu/drm/radeon/radeon.ko.zst: kernel/drivers/gpu/drm/drm_exec.ko.zst kernel/drivers/gpu/drm/drm_ttm_helper.ko.zst\n",
            ),
            alias: parse_alias(ALIAS),
        }
    }

    #[test]
    fn a_device_takes_the_module_that_names_it() {
        let modules = modules();
        // A Radeon HD 7970, which both name: radeon.
        assert_eq!(
            modules.for_device("pci:v00001002d00006798sv00001043sd00000444bc03sc00i00"),
            Some("radeon".into())
        );
        // A Radeon RX 5700 XT.
        assert_eq!(
            modules.for_device("pci:v00001002d0000731Fsv00001DA2sd0000E411bc03sc00i00"),
            Some("amdgpu".into())
        );
        // A chip newer than either knows by name: amdgpu.
        assert_eq!(
            modules.for_device("pci:v00001002d00007550sv00001DA2sd0000E490bc03sc00i00"),
            Some("amdgpu".into())
        );
        // The Inspiron's GeForce GTX 960M.
        assert_eq!(
            modules.for_device("pci:v000010DEd0000139Bsv00001028sd000006E4bc03sc02i00"),
            Some("nouveau".into())
        );
        assert_eq!(
            modules.for_device("pci:v00008086d0000191Bsv00001028sd000006E4bc03sc00i00"),
            None
        );
    }

    #[test]
    fn names_and_patterns() {
        assert_eq!(
            module_name("kernel/drivers/gpu/drm/scheduler/gpu-sched.ko.zst"),
            "gpu_sched"
        );
        assert_eq!(module_name("nvidia-drm.ko"), "nvidia_drm");
        assert!(matches("a*b?d*", "aXXbcdEE"));
        assert!(!matches("a*b?d", "aXXbcdEE"));
        assert!(matches("*", ""));
    }

    #[test]
    fn what_a_module_needs_is_loaded_first() {
        // Nothing can be loaded here: the first file it tries says where
        // it began.
        let mut done = HashSet::from(["drm_ttm_helper".to_string()]);
        let error = modules().load("radeon", "", &mut done).unwrap_err();
        assert!(error.starts_with("drm_exec (for radeon)"), "{error}");
        assert_eq!(
            modules().load("i915", "", &mut done).unwrap_err(),
            "no module i915"
        );
    }
}
