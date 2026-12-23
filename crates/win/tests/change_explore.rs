//! Prints what Windows does. To be replaced by real checks.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "a test stops at the first surprise"
)]

mod change_support;
mod worker_support;

use change_support::{Loopback, output};
use mend_core::{
    contract::{IpFamily, Target, Value},
    machine::Machine,
};
use mend_win::change::{Pc, System, User};
use worker_support::{Place, alone, disposable, with_consent};

fn sh(command: &str) {
    println!(
        "--- {command}\n{}",
        output("powershell", &["-NoProfile", "-Command", command])
    );
}

const WINHTTP: &str = r"reg query 'HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Connections'; reg query 'HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Internet Settings\Connections'; reg query 'HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Connections'; reg query 'HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings' ; reg query 'HKLM\SYSTEM\CurrentControlSet\Services\WinHttpAutoProxySvc\Parameters'; netsh winhttp show proxy; netsh winhttp show advproxy";

#[test]
fn explore() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    with_consent(&place.base(), |_, agreed| {
        let mut pc = Pc::<System>::change(agreed);
        let proxy = Target::WinHttpProxy;
        for change in [
            "'as it was'",
            "netsh winhttp set proxy 'a.example:80' '<local>;b.example'",
            "netsh winhttp set advproxy setting-scope=machine settings='{\\\"Proxy\\\":\\\"\\\",\\\"ProxyBypass\\\":\\\"\\\",\\\"AutoconfigUrl\\\":\\\"http://a.example/x.pac\\\",\\\"AutoDetect\\\":true}'",
            "netsh winhttp set advproxy setting-scope=user settings='{\\\"Proxy\\\":\\\"c.example:80\\\",\\\"ProxyBypass\\\":\\\"\\\",\\\"AutoconfigUrl\\\":\\\"\\\",\\\"AutoDetect\\\":false}'",
            "netsh winhttp reset proxy",
            "netsh winhttp reset advproxy",
        ] {
            sh(change);
            sh(WINHTTP);
            println!("we read {:?}", pc.read(&proxy));
        }
        let set = Value::Proxy {
            server: "a.example:80".into(),
            bypass: Some("<local>;b.example".into()),
        };
        println!("ours: {:?}", pc.replace(&proxy, &Value::Absent, &set));
        sh(WINHTTP);
        println!("we read {:?}", pc.read(&proxy));
        println!("back: {:?}", pc.replace(&proxy, &set, &Value::Absent));
        sh(WINHTTP);

        let loopback = Loopback::new();
        let guid = loopback.guid.clone();
        println!("adapter {guid}");
        let show = || {
            for service in ["Tcpip", "Tcpip6"] {
                sh(&format!(
                    r"reg query 'HKLM\SYSTEM\CurrentControlSet\Services\{service}\Parameters\Interfaces\{guid}' /s"
                ));
            }
            sh(&format!(
                "Get-NetAdapter -IncludeHidden | ? InterfaceGuid -eq '{guid}' | fl Name,InterfaceDescription,pnpdeviceid,AdminStatus,ifOperStatus,Status; Get-NetAdapter -IncludeHidden | ? InterfaceGuid -eq '{guid}' | Get-DnsClientServerAddress | ft -auto"
            ));
        };
        show();
        let (v4, v6) = (IpFamily::V4, IpFamily::V6);
        for (family, servers) in [
            (v4, "192.0.2.1,192.0.2.2"),
            (v4, "192.0.2.1 192.0.2.2"),
            (v6, "2001:db8::1,2001:db8::2"),
        ] {
            let target = Target::AdapterDns {
                adapter: guid.clone(),
                family,
            };
            println!(
                "automatic {:?}",
                pc.holds(
                    mend_core::contract::Precondition::AddressIsAutomatic,
                    &target
                )
            );
            let present = pc.read(&target).unwrap();
            println!("{family:?} holds {present:?}");
            let new = Value::Servers(servers.into());
            println!(
                "set {:?}, now {:?}",
                pc.replace(&target, &present, &new),
                pc.read(&target)
            );
            show();
            let now = pc.read(&target).unwrap();
            println!(
                "cleared {:?}, now {:?}",
                pc.replace(&target, &now, &Value::Absent),
                pc.read(&target)
            );
            show();
        }
        let adapter = Target::Adapter {
            adapter: guid.clone(),
        };
        println!("adapter {:?}", pc.read(&adapter));
        let id = output(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                &format!(
                    "(Get-NetAdapter -IncludeHidden | ? InterfaceGuid -eq '{guid}').pnpdeviceid"
                ),
            ],
        );
        sh(&format!("pnputil /disable-device '{id}'"));
        println!("adapter {:?}", pc.read(&adapter));
        show();
        println!(
            "up again {:?} {:?}",
            pc.replace(&adapter, &Value::AdapterDown, &Value::Done),
            pc.read(&adapter)
        );
        println!(
            "restart {:?} {:?}",
            pc.replace(&adapter, &Value::AdapterUp, &Value::Done),
            pc.read(&adapter)
        );
        show();
        sh(
            "netsh interface set interface name=(Get-NetAdapter -IncludeHidden | ? pnpdeviceid -like 'ROOT\\NET*').Name admin=disabled",
        );
        println!("adapter {:?}", pc.read(&adapter));
        println!(
            "up again {:?} {:?}",
            pc.replace(&adapter, &Value::AdapterDown, &Value::Done),
            pc.read(&adapter)
        );
        println!(
            "cache {:?}",
            pc.replace(&Target::DnsCache, &Value::Unknown, &Value::Done)
        );

        for catalog in ["Protocol_Catalog9", "NameSpace_Catalog5"] {
            sh(&format!(
                r"reg query 'HKLM\SYSTEM\CurrentControlSet\Services\WinSock2\Parameters\{catalog}' /s > $env:TEMP\{catalog}-before.txt; (gc $env:TEMP\{catalog}-before.txt).Count"
            ));
        }
        println!(
            "winsock {:?}",
            pc.replace(&Target::WinsockCatalog, &Value::Unknown, &Value::Done)
        );
        for catalog in ["Protocol_Catalog9", "NameSpace_Catalog5"] {
            sh(&format!(
                r"reg query 'HKLM\SYSTEM\CurrentControlSet\Services\WinSock2\Parameters\{catalog}' /s > $env:TEMP\{catalog}-after.txt; compare-object (gc $env:TEMP\{catalog}-before.txt) (gc $env:TEMP\{catalog}-after.txt) | select -first 20 | ft -auto -wrap"
            ));
        }
        sh(
            "reg query 'HKLM\\SYSTEM\\CurrentControlSet\\Services\\WinSock2\\Parameters'; curl.exe -sI https://github.com | select -first 1",
        );

        let mut user = Pc::<User>::change(agreed);
        let look = r"reg query 'HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings' | Select-String Proxy,AutoConfig; reg query 'HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Connections'; [System.Net.WebRequest]::GetSystemWebProxy().GetProxy('http://example.com').AbsoluteUri";
        sh(look);
        let target = |name| {
            mend_core::catalogue::find(name)
                .unwrap()
                .target
                .fixed()
                .unwrap()
        };
        let (enable, script) = (target("user_proxy_off"), target("user_proxy_script_off"));
        let api = "Add-Type -Namespace W -Name I -MemberDefinition '[DllImport(\"wininet.dll\")] public static extern bool InternetSetOption(IntPtr h,int o,IntPtr b,int l);'; [W.I]::InternetSetOption(0,39,0,0); [W.I]::InternetSetOption(0,37,0,0)";
        let key = r"'HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings'";
        sh(&format!(
            "reg add {key} /v ProxyServer /d 127.0.0.1:9 /f; reg add {key} /v ProxyEnable /t REG_DWORD /d 1 /f"
        ));
        sh(look);
        sh(api);
        sh(look);
        println!("off by hand, nobody told");
        sh(&format!(
            "reg add {key} /v ProxyEnable /t REG_DWORD /d 0 /f"
        ));
        sh(look);
        sh(&format!(
            "reg add {key} /v ProxyEnable /t REG_DWORD /d 1 /f"
        ));
        sh(look);
        println!(
            "off by us {:?}",
            user.replace(&enable, &Value::dword(1), &Value::dword(0))
        );
        sh(look);
        println!(
            "on by us {:?}",
            user.replace(&enable, &Value::dword(0), &Value::dword(1))
        );
        sh(look);
        println!(
            "off by us {:?}",
            user.replace(&enable, &Value::dword(1), &Value::dword(0))
        );
        let old = Value::Registry {
            kind: 1,
            data: mend_core::contract::Bytes(
                "http://127.0.0.1:9/x.pac\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
        };
        println!(
            "script by us {:?}",
            user.replace(&script, &Value::Absent, &old)
        );
        sh(look);
        println!(
            "script gone {:?}",
            user.replace(&script, &old, &Value::Absent)
        );
        sh(look);
        sh(&format!("reg delete {key} /v ProxyServer /f"));
    });
    panic!("read the output");
}
