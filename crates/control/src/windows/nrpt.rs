//! DNS policy: tells Windows to send lookups for given domains, and only
//! those, to our DNS responder. See [MS-GPNRPT] for the registry format.

use std::io;
use std::net::Ipv4Addr;
use std::ptr::{null, null_mut};

use windows_service::service::ServiceAccess;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, FARPROC, FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Services::{
    ControlService, SERVICE_CONTROL_PARAMCHANGE, SERVICE_STATUS,
};

use super::{SERVICE_NAME, scm, wide};
use crate::{Error, Failure};

/// Windows ignores further names in a rule. Undocumented; Tailscale found out.
const MAX_NAMES_PER_RULE: usize = 50;
/// How many rules we may own. One is enough for 25 domains.
const MAX_RULES: usize = 4;
/// Use the DNS servers named in the rule, and nothing else.
const CONFIG_GENERIC_DNS_SERVERS: u32 = 0x8;

/// Where rules live. Windows ignores `local` when `group_policy` exists.
struct Table {
    root: HKEY,
    local: String,
    group_policy: String,
}

impl Table {
    fn system() -> Self {
        Self {
            root: HKEY_LOCAL_MACHINE,
            local: r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig".into(),
            group_policy: r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig"
                .into(),
        }
    }

    /// Replaces our rules.
    fn write(&self, domains: &[&str], server: Ipv4Addr) -> io::Result<()> {
        let rules = rules(domains)?;
        self.remove()?;
        let base = if Key::open(self.root, &self.group_policy)?.is_some() {
            &self.group_policy
        } else {
            // Part of Windows, so if it is missing it has to be a normal key:
            // a volatile one would stop other programs from adding rules.
            Key::create(self.root, &self.local, REG_OPTION_NON_VOLATILE)?;
            &self.local
        };
        rules.iter().enumerate().try_for_each(|(i, names)| {
            // Volatile keys are never written to disk.
            let path = format!(r"{base}\{}", rule_id(i));
            let key = Key::create(self.root, &path, REG_OPTION_VOLATILE)?;
            key.set_string("DisplayName", SERVICE_NAME)?;
            key.set_string("Comment", "Added by DODPI while it runs. Discord only.")?;
            key.set_bytes("Name", REG_MULTI_SZ, &multi_sz(names))?;
            key.set_string("GenericDNSServers", &server.to_string())?;
            key.set_dword("ConfigOptions", CONFIG_GENERIC_DNS_SERVERS)?;
            key.set_dword("Version", 1)
        })
    }

    /// Deletes our rules from both places. Returns whether there were any.
    fn remove(&self) -> io::Result<bool> {
        let mut found = false;
        let mut result = Ok(());
        for base in [&self.local, &self.group_policy] {
            for i in 0..MAX_RULES {
                let path = wide(format!(r"{base}\{}", rule_id(i)));
                // SAFETY: `path` is a NUL-terminated string that outlives the call.
                match unsafe { RegDeleteKeyExW(self.root, path.as_ptr(), 0, 0) } {
                    0 => found = true,
                    ERROR_FILE_NOT_FOUND => {}
                    e => result = Err(win32(e)),
                }
            }
        }
        result.map(|()| found)
    }
}

/// Fixed, so that leftovers can be recognised as ours.
fn rule_id(index: usize) -> String {
    format!("{{6D0C6A5E-3F7B-4B52-9E1D-D0D9100000{index:02X}}}")
}

/// Names for each rule. "example.com" is that name alone and ".example.com"
/// everything below it, so each domain needs both.
fn rules(domains: &[&str]) -> io::Result<Vec<Vec<String>>> {
    let names: Vec<_> = domains
        .iter()
        .flat_map(|d| [d.to_string(), format!(".{d}")])
        .collect();
    let rules: Vec<_> = names
        .chunks(MAX_NAMES_PER_RULE)
        .map(<[_]>::to_vec)
        .collect();
    if rules.len() > MAX_RULES {
        return Err(io::Error::other("too many domains"));
    }
    Ok(rules)
}

/// REG_MULTI_SZ: NUL-terminated strings, then one more NUL. UTF-16LE.
fn multi_sz(strings: &[String]) -> Vec<u8> {
    bytes(strings.iter().flat_map(wide).chain([0]))
}

fn bytes(units: impl IntoIterator<Item = u16>) -> Vec<u8> {
    units.into_iter().flat_map(u16::to_le_bytes).collect()
}

fn win32(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

fn check(code: u32) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(win32(code)) }
}

struct Key(HKEY);

impl Key {
    fn create(root: HKEY, path: &str, options: REG_OPEN_CREATE_OPTIONS) -> io::Result<Self> {
        let mut key = null_mut();
        // SAFETY: the strings are NUL-terminated and `key` receives a handle
        // that `Key` closes.
        check(unsafe {
            RegCreateKeyExW(
                root,
                wide(path).as_ptr(),
                0,
                null(),
                options,
                KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            )
        })?;
        Ok(Self(key))
    }

    fn open(root: HKEY, path: &str) -> io::Result<Option<Self>> {
        let mut key = null_mut();
        // SAFETY: as in `create`.
        match unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_QUERY_VALUE, &mut key) } {
            0 => Ok(Some(Self(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            e => Err(win32(e)),
        }
    }

    fn set_bytes(&self, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> io::Result<()> {
        // SAFETY: pointer and length describe `data`; `name` is NUL-terminated.
        check(unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                kind,
                data.as_ptr(),
                data.len() as u32,
            )
        })
    }

    fn set_string(&self, name: &str, value: &str) -> io::Result<()> {
        self.set_bytes(name, REG_SZ, &bytes(wide(value)))
    }

    fn set_dword(&self, name: &str, value: u32) -> io::Result<()> {
        self.set_bytes(name, REG_DWORD, &value.to_le_bytes())
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Keeps the DNS policy in place until dropped, so that every way out of the
/// service removes it.
pub struct DnsPolicy(());

impl DnsPolicy {
    /// Needs LocalSystem.
    pub fn apply(domains: &[&str], server: Ipv4Addr) -> Result<Self, Error> {
        let policy = Self(()); // from here on, failing removes what was written
        Table::system()
            .write(domains, server)
            .map_err(|e| Error::new(Failure::DnsPolicy, e))?;
        reload_dns();
        Ok(policy)
    }
}

impl Drop for DnsPolicy {
    fn drop(&mut self) {
        if let Err(e) = clear() {
            tracing::error!("DNS policy not removed: {e}");
        }
    }
}

/// Removes our rules, including those a crash left behind.
pub fn clear() -> Result<(), Error> {
    let removed = Table::system()
        .remove()
        .map_err(|e| Error::new(Failure::DnsPolicy, e))?;
    if removed {
        reload_dns();
    }
    Ok(())
}

/// Makes the DNS client read the rules again and forget what it knew. Failures
/// are only logged: the rules themselves are right by now, and Windows also
/// watches the registry by itself.
fn reload_dns() {
    let policy_key = Table::system().group_policy;
    if matches!(Key::open(HKEY_LOCAL_MACHINE, &policy_key), Ok(Some(_))) {
        // What Windows itself sends after a group policy change. LocalSystem only.
        type Notify = unsafe extern "system" fn(i32, *const u16, u32) -> u32;
        let notified = with_system_function("userenv.dll", c"GenerateGPNotification", |f| {
            // SAFETY: BOOL (machine), LPCWSTR (product name), DWORD (options).
            let notify: Notify = unsafe { std::mem::transmute(f) };
            check(unsafe { notify(1, wide(SERVICE_NAME).as_ptr(), 0) })
        });
        if let Err(e) = notified {
            tracing::warn!("group policy notification failed: {e}");
        }
    }

    if let Err(e) = notify_dns_client() {
        tracing::warn!("DNS client did not accept the reload request: {e}");
    }

    // What `ipconfig /flushdns` calls.
    type Flush = unsafe extern "system" fn() -> i32;
    let flushed = with_system_function("dnsapi.dll", c"DnsFlushResolverCache", |f| {
        // SAFETY: BOOL, no parameters.
        let flush: Flush = unsafe { std::mem::transmute(f) };
        if unsafe { flush() } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });
    if let Err(e) = flushed {
        tracing::warn!("DNS cache not flushed: {e}");
    }
}

fn notify_dns_client() -> Result<(), Error> {
    let dnscache = scm::open("Dnscache", ServiceAccess::PAUSE_CONTINUE)?;
    let mut status = SERVICE_STATUS::default();
    // SAFETY: the handle is valid while `dnscache` lives.
    if unsafe {
        ControlService(
            dnscache.raw_handle(),
            SERVICE_CONTROL_PARAMCHANGE,
            &mut status,
        )
    } == 0
    {
        return Err(Error::new(
            Failure::ServiceManager,
            io::Error::last_os_error(),
        ));
    }
    Ok(())
}

/// Calls an undocumented function of a system library. Looked up at run time
/// so the program still starts if a Windows update drops it.
fn with_system_function(
    library: &str,
    name: &std::ffi::CStr,
    call: impl FnOnce(FARPROC) -> io::Result<()>,
) -> io::Result<()> {
    struct Library(HMODULE);
    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: we own the handle.
            unsafe { FreeLibrary(self.0) };
        }
    }
    // SAFETY: the strings are NUL-terminated; only System32 is searched.
    unsafe {
        let library = LoadLibraryExW(
            wide(library).as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return Err(io::Error::last_os_error());
        }
        let library = Library(library);
        match GetProcAddress(library.0, name.as_ptr().cast()) {
            None => Err(io::Error::last_os_error()),
            function => call(function),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table under a volatile key in HKCU, deleted afterwards.
    struct TestTable(Table);

    impl TestTable {
        fn new(name: &str) -> Self {
            let base = format!(r"Software\DODPI-test-{}-{name}", std::process::id());
            let table = Table {
                root: HKEY_CURRENT_USER,
                local: format!(r"{base}\local"),
                group_policy: format!(r"{base}\policy"),
            };
            Key::create(table.root, &base, REG_OPTION_VOLATILE).unwrap();
            Key::create(table.root, &table.local, REG_OPTION_VOLATILE).unwrap();
            Self(table)
        }

        fn has_rule(&self, base: &str) -> bool {
            Key::open(self.0.root, &format!(r"{base}\{}", rule_id(0)))
                .unwrap()
                .is_some()
        }
    }

    impl Drop for TestTable {
        fn drop(&mut self) {
            let base = self.0.local.trim_end_matches(r"\local");
            unsafe { RegDeleteTreeW(self.0.root, wide(base).as_ptr()) };
            assert!(Key::open(self.0.root, base).unwrap().is_none());
        }
    }

    fn read(table: &Table, path: &str, name: &str) -> (REG_VALUE_TYPE, Vec<u8>) {
        let (mut kind, mut data, mut size) = (0, vec![0; 4096], 4096);
        check(unsafe {
            RegGetValueW(
                table.root,
                wide(path).as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_ANY,
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut size,
            )
        })
        .unwrap();
        data.truncate(size as usize);
        (kind, data)
    }

    const SERVER: Ipv4Addr = Ipv4Addr::new(127, 77, 0, 1);

    #[test]
    fn multi_sz_ends_with_two_nuls() {
        let encoded = multi_sz(&["ab".into(), ".c".into()]);
        assert_eq!(encoded, b"a\0b\0\0\0.\0c\0\0\0\0\0");
    }

    #[test]
    fn rules_cover_domain_and_subdomains() {
        let rules = rules(&["discord.com", "dis.gd"]).unwrap();
        assert_eq!(
            rules,
            [["discord.com", ".discord.com", "dis.gd", ".dis.gd"]]
        );
    }

    #[test]
    fn rules_are_split_and_limited() {
        let sizes =
            |n| rules(&vec!["x.com"; n]).map(|r| r.iter().map(Vec::len).collect::<Vec<_>>());
        assert_eq!(sizes(25).unwrap(), vec![50]);
        assert_eq!(sizes(26).unwrap(), vec![50, 2]);
        assert_eq!(sizes(100).unwrap(), vec![50; 4]);
        assert!(sizes(101).is_err());
    }

    #[test]
    fn rule_ids_are_distinct_guids() {
        let ids: std::collections::HashSet<_> = (0..MAX_RULES).map(rule_id).collect();
        assert_eq!(ids.len(), MAX_RULES);
        assert!(ids.iter().all(|id| id.len() == 38));
    }

    #[test]
    fn writes_and_removes_local_rule() {
        let test = TestTable::new("local");
        let table = &test.0;
        assert!(!table.remove().unwrap());
        table.write(&["discord.com"], SERVER).unwrap();
        table.write(&["discord.com"], SERVER).unwrap(); // replaces

        let path = format!(r"{}\{}", table.local, rule_id(0));
        let value = |name| read(table, &path, name);
        assert_eq!(value("Version"), (REG_DWORD, vec![1, 0, 0, 0]));
        assert_eq!(value("ConfigOptions"), (REG_DWORD, vec![8, 0, 0, 0]));
        assert_eq!(
            value("Name"),
            (
                REG_MULTI_SZ,
                multi_sz(&["discord.com".into(), ".discord.com".into()])
            )
        );
        assert_eq!(
            value("GenericDNSServers"),
            (REG_SZ, bytes(wide("127.77.0.1")))
        );
        assert_eq!(value("DisplayName"), (REG_SZ, bytes(wide("DODPI"))));
        assert!(
            Key::open(table.root, &table.group_policy)
                .unwrap()
                .is_none()
        );

        // Only volatile keys refuse to get a normal child.
        let child = Key::create(table.root, &format!(r"{path}\x"), REG_OPTION_NON_VOLATILE);
        assert!(child.is_err(), "rule key is not volatile");

        assert!(table.remove().unwrap());
        assert!(!test.has_rule(&table.local));
        assert!(!table.remove().unwrap());
    }

    #[test]
    fn uses_group_policy_table_when_present() {
        let test = TestTable::new("policy");
        let table = &test.0;
        let foreign = format!(r"{}\someone-else", table.group_policy);
        Key::create(table.root, &foreign, REG_OPTION_VOLATILE).unwrap();

        table.write(&["discord.com"], SERVER).unwrap();
        assert!(test.has_rule(&table.group_policy));
        assert!(!test.has_rule(&table.local));

        assert!(table.remove().unwrap());
        assert!(!test.has_rule(&table.group_policy));
        assert!(Key::open(table.root, &foreign).unwrap().is_some());
    }

    #[test]
    fn undocumented_functions_exist() {
        for (library, name) in [
            ("dnsapi.dll", c"DnsFlushResolverCache"),
            ("userenv.dll", c"GenerateGPNotification"),
        ] {
            with_system_function(library, name, |_| Ok(())).unwrap();
        }
        assert!(with_system_function("dnsapi.dll", c"NoSuchThing", |_| Ok(())).is_err());
    }
}
