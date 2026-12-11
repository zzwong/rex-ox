use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::mpsc,
};

use super::*;

enum Snapshot {
    Motion(u32),
    Missing,
    Unavailable,
}

struct SettingsPortal {
    snapshot: Snapshot,
    reads: usize,
}

#[zbus::interface(name = "org.freedesktop.portal.Settings")]
impl SettingsPortal {
    #[zbus(name = "ReadAll")]
    fn read_all(&mut self, namespaces: Vec<String>) -> zbus::fdo::Result<Settings<'static>> {
        assert_eq!(namespaces, [APPEARANCE]);
        self.reads += 1;
        let keys = match self.snapshot {
            Snapshot::Motion(value) => HashMap::from([(REDUCED_MOTION, Variant::U32(value))]),
            Snapshot::Missing => HashMap::new(),
            Snapshot::Unavailable => return Err(zbus::fdo::Error::Failed("temporarily unavailable".into())),
        };
        Ok(HashMap::from([(APPEARANCE, keys)]))
    }
}

async fn emit_motion(service: &Connection, value: Variant<'_>) {
    service
        .emit_signal(None::<&str>, PATH, INTERFACE, "SettingChanged", &(APPEARANCE, REDUCED_MOTION, value))
        .await
        .unwrap();
}

#[tokio::test]
async fn retains_portal_motion_until_the_owner_changes() {
    let (_dir, mut daemon) = crate::test_bus::private_bus();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
        let bus = || zbus::connection::Builder::address(address.trim());
        let service = bus()
            .name(DESTINATION)
            .allow_name_replacements(true)
            .serve_at(PATH, SettingsPortal { snapshot: Snapshot::Motion(0), reads: 0 })
            .build()
            .await
            .unwrap();
        let portal = service.object_server().interface::<_, SettingsPortal>(PATH).await.unwrap();
        let client = bus().build().await.unwrap();
        let (send, mut changes) = mpsc::unbounded_channel();
        let watcher = tokio::spawn(watch_proxy(proxy(&client).await.unwrap(), move |value| {
            let _ = send.send(value);
        }));
        assert_eq!(changes.recv().await.unwrap(), Some(false));

        let startup_reads = portal.get().await.reads;
        portal.get_mut().await.snapshot = Snapshot::Unavailable;
        emit_motion(&service, Variant::U32(1)).await;
        assert_eq!(changes.recv().await.unwrap(), Some(true), "a failed ReadAll must keep the new signal value");
        let failed_reads = portal.get().await.reads;
        assert!(failed_reads > startup_reads);

        portal.get_mut().await.snapshot = Snapshot::Missing;
        // Trigger a refresh without supplying another usable signal value.
        emit_motion(&service, Variant::Bool(false)).await;
        assert_eq!(changes.recv().await.unwrap(), Some(true), "a missing key must keep the previous value");
        assert!(portal.get().await.reads > failed_reads);

        // Replace the owner directly so a gap with no owner cannot clear the value first.
        let replacement = bus()
            .name(DESTINATION)
            .replace_existing_names(true)
            .serve_at(PATH, SettingsPortal { snapshot: Snapshot::Missing, reads: 0 })
            .build()
            .await
            .unwrap();
        assert_eq!(changes.recv().await.unwrap(), None, "the new owner must not inherit the previous value");
        let replacement_portal = replacement.object_server().interface::<_, SettingsPortal>(PATH).await.unwrap();
        assert!(replacement_portal.get().await.reads > 0, "the watcher must read from the new owner");

        replacement_portal.get_mut().await.snapshot = Snapshot::Motion(0);
        emit_motion(&replacement, Variant::U32(1)).await;
        assert_eq!(changes.recv().await.unwrap(), Some(false), "the new owner's snapshot must win");
        watcher.abort();
    })
    .await
    .expect("private Settings portal round trip timed out");
}
