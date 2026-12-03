use std::{ffi::OsStr, time::Duration};

use futures::future::{Either, select};
use gpui_kit::Context;
use rustix::fs::{Access, AtFlags, CWD, accessat};
use tokio::sync::OnceCell;
use zbus::{Address, address::Transport};

use super::Workspace;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
static AVAILABLE: OnceCell<bool> = OnceCell::const_new();

pub(super) fn available() -> bool {
    AVAILABLE.get().copied().unwrap_or_default()
}

pub(super) fn probe(cx: &mut Context<Workspace>) {
    if AVAILABLE.initialized() {
        return;
    }
    let executor = cx.background_executor().clone();
    let task = executor.spawn({
        let executor = executor.clone();
        async move {
            AVAILABLE
                .get_or_init(|| async {
                    let path = std::env::var_os("PATH");
                    let portal = async { portal_has_owner(Address::session()?).await };
                    executable_on_path(path.as_deref())
                        || matches!(
                            select(Box::pin(portal), executor.timer(Duration::from_secs(2))).await,
                            Either::Left((Ok(true), _))
                        )
                })
                .await;
        }
    });
    cx.spawn(async move |this, cx| {
        task.await;
        let _ = this.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

fn executable_on_path(path: Option<&OsStr>) -> bool {
    path.is_some_and(|path| {
        std::env::split_paths(path).any(|dir| {
            ["xdg-open", "gio"].into_iter().any(|name| {
                let candidate = dir.join(name);
                candidate.is_file() && accessat(CWD, candidate, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
            })
        })
    })
}

async fn portal_has_owner(address: Address) -> zbus::Result<bool> {
    // Some D-Bus transports (such as unixexec) start a process to connect.
    if !matches!(address.transport(), Transport::Unix(_) | Transport::Tcp(_)) {
        return Ok(false);
    }
    let bus = zbus::connection::Builder::address(address).build().await?;
    let proxy = zbus::fdo::DBusProxy::new(&bus).await?;
    // NameHasOwner asks the bus itself, so it won't activate the portal.
    proxy.name_has_owner(zbus::names::BusName::from_static_str(PORTAL)?).await.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    #[test]
    fn checks_for_an_executable_without_running_it() {
        let dir = tempdir();
        let path = Some(dir.path().as_os_str());
        assert!(!executable_on_path(None));
        assert!(!executable_on_path(path));
        let xdg_open = dir.path().join("xdg-open");
        fs::create_dir(&xdg_open).unwrap();
        assert!(!executable_on_path(path));
        fs::remove_dir(&xdg_open).unwrap();
        for name in ["xdg-open", "gio"] {
            let candidate = dir.path().join(name);
            // Empty files suffice: discovery checks access, not execution.
            fs::write(&candidate, "").unwrap();
            fs::set_permissions(&candidate, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(!executable_on_path(path));
            fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(executable_on_path(path));
            fs::remove_file(candidate).unwrap();
        }
    }

    #[tokio::test]
    async fn checks_the_portal_name_on_a_private_bus() {
        let (_dir, mut daemon) = crate::test_bus::private_bus();
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
            let address: Address = address.trim().parse().unwrap();
            assert!(!portal_has_owner(address.clone()).await.unwrap());
            let owner = zbus::connection::Builder::address(address.clone()).build().await.unwrap();
            owner.request_name(PORTAL).await.unwrap();
            assert!(portal_has_owner(address.clone()).await.unwrap());
            owner.release_name(PORTAL).await.unwrap();
            assert!(!portal_has_owner(address).await.unwrap());
        })
        .await
        .unwrap();
        daemon.kill().await.unwrap();
    }

    fn tempdir() -> tempfile::TempDir {
        let tmp = std::env::var_os("TMPDIR").unwrap_or_else(|| "/var/tmp".into());
        tempfile::Builder::new().prefix("rex-ox-reveal.").tempdir_in(tmp).unwrap()
    }
}
