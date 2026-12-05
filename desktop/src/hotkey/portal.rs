use super::linux::{HotkeyAction, APP_ID};
use async_channel::{Receiver, Sender};
use futures_lite::{future, StreamExt};
use serde::Serialize;
use std::{collections::HashMap, io, thread, time::Duration};
use zbus::{
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Str},
    Proxy,
};

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const DICTATION: &str = "toggle-dictation";

type Options = HashMap<String, OwnedValue>;
type Shortcuts = Vec<(String, Options)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutStatus {
    Checking,
    Ready,
    Setting,
    Registered {
        trigger: Option<String>,
        can_change: bool,
    },
    Failed,
    Unavailable,
}

#[derive(Clone, Copy)]
pub enum ShortcutRequest {
    Set,
    Change,
    Disable,
}

pub(super) fn start(
    events: Sender<HotkeyAction>,
    restore: bool,
) -> io::Result<Sender<ShortcutRequest>> {
    let (requests, receiver) = async_channel::bounded(1);
    thread::Builder::new()
        .name("tdt-shortcut-portal".into())
        .spawn(move || {
            future::block_on(async {
                if let Err(error) = future::or(run(&events, &receiver, restore), async {
                    events.closed().await;
                    Ok(())
                })
                .await
                {
                    voice_stt_desktop::log::note(&format!("Desktop shortcut unavailable: {error}"));
                    publish(&events, ShortcutStatus::Unavailable).await;
                }
            });
        })?;
    Ok(requests)
}

async fn run(
    events: &Sender<HotkeyAction>,
    requests: &Receiver<ShortcutRequest>,
    mut restore: bool,
) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::session()?
        .method_timeout(Duration::from_secs(5))
        .build()
        .await?;
    let registry = Proxy::new(
        &connection,
        DESTINATION,
        DESKTOP_PATH,
        "org.freedesktop.host.portal.Registry",
    )
    .await?;
    let _: () = registry.call("Register", &(APP_ID, Options::new())).await?;
    let portal = Proxy::new(&connection, DESTINATION, DESKTOP_PATH, SHORTCUTS).await?;
    let can_change = portal.get_property::<u32>("version").await? >= 2;

    if !restore {
        publish(events, ShortcutStatus::Ready).await;
    }
    for attempt in 1.. {
        if !restore && requests.recv().await.is_err() {
            break;
        }
        restore = false;
        publish(events, ShortcutStatus::Setting).await;

        let token = format!("tdt_create_{attempt}");
        let options = Options::from([
            string_option("handle_token", token.clone()),
            string_option("session_handle_token", format!("tdt_session_{attempt}")),
        ]);
        let create = request(&portal, "CreateSession", &token, &options).await?;
        let Some(mut response) = create else {
            publish(events, ShortcutStatus::Failed).await;
            continue;
        };
        let handle = response.remove("session_handle").ok_or_else(|| {
            zbus::Error::Failure("Shortcut portal did not return a session handle.".into())
        })?;
        let path = match <&str>::try_from(&handle) {
            Ok(path) => OwnedObjectPath::try_from(path)?,
            Err(_) => OwnedObjectPath::try_from(handle)?,
        };
        let session = Proxy::new(
            &connection,
            DESTINATION,
            path.clone(),
            "org.freedesktop.portal.Session",
        )
        .await?;
        let mut signals = portal.receive_all_signals().await?;
        let mut closed = session.receive_signal("Closed").await?;
        let token = format!("tdt_bind_{attempt}");
        let options = Options::from([string_option("handle_token", token.clone())]);
        let shortcuts = [(
            DICTATION,
            Options::from([string_option("description", "Start or stop dictation")]),
        )];
        let arguments = (&path, shortcuts, "", &options);
        let binding = future::or(
            request(&portal, "BindShortcuts", &token, &arguments),
            async {
                closed.next().await;
                Err(session_closed())
            },
        )
        .await;
        let mut response = match binding {
            Ok(Some(response)) => response,
            Ok(None) => {
                let _ = session.call::<_, _, ()>("Close", &()).await;
                publish(events, ShortcutStatus::Ready).await;
                continue;
            }
            Err(error) => {
                let _ = session.call::<_, _, ()>("Close", &()).await;
                voice_stt_desktop::log::note(&format!(
                    "Could not bind the desktop shortcut: {error}"
                ));
                publish(events, ShortcutStatus::Failed).await;
                continue;
            }
        };
        let shortcuts = response
            .remove("shortcuts")
            .map(Shortcuts::try_from)
            .transpose()?
            .unwrap_or_default();
        let mut can_change = can_change;
        let mut trigger = trigger_description(&shortcuts);
        let mut pressed = false;
        publish(
            events,
            ShortcutStatus::Registered {
                trigger: trigger.clone(),
                can_change,
            },
        )
        .await;

        enum Event {
            Signal(Option<zbus::Message>),
            Command(Result<ShortcutRequest, async_channel::RecvError>),
            Closed,
        }

        loop {
            let event = future::or(
                async { Event::Signal(signals.next().await) },
                future::or(async { Event::Command(requests.recv().await) }, async {
                    closed.next().await;
                    Event::Closed
                }),
            )
            .await;
            match event {
                Event::Command(Ok(ShortcutRequest::Change)) if can_change => {
                    let result: zbus::Result<()> = portal
                        .call("ConfigureShortcuts", &(&path, "", Options::new()))
                        .await;
                    if let Err(error) = result {
                        voice_stt_desktop::log::note(&format!(
                            "Could not open desktop shortcut settings: {error}"
                        ));
                        can_change = false;
                        publish(
                            events,
                            ShortcutStatus::Registered {
                                trigger: trigger.clone(),
                                can_change,
                            },
                        )
                        .await;
                    }
                }
                Event::Command(Ok(ShortcutRequest::Disable)) => {
                    session.call::<_, _, ()>("Close", &()).await?;
                    publish(events, ShortcutStatus::Ready).await;
                    break;
                }
                Event::Command(Ok(_)) => {}
                Event::Command(Err(_)) => return Ok(()),
                Event::Signal(Some(signal)) => {
                    let header = signal.header();
                    match header.member().map(|member| member.as_str()) {
                        Some(member @ ("Activated" | "Deactivated")) => {
                            let (handle, id, _, _): (OwnedObjectPath, String, u64, Options) =
                                signal.body().deserialize()?;
                            if handle == path && id == DICTATION {
                                let active = member == "Activated";
                                if active && !pressed {
                                    let _ = events.send(HotkeyAction::Toggle).await;
                                }
                                pressed = active;
                            }
                        }
                        Some("ShortcutsChanged") => {
                            let (handle, shortcuts): (OwnedObjectPath, Shortcuts) =
                                signal.body().deserialize()?;
                            if handle == path {
                                trigger = trigger_description(&shortcuts);
                                pressed = false;
                                publish(
                                    events,
                                    ShortcutStatus::Registered {
                                        trigger: trigger.clone(),
                                        can_change,
                                    },
                                )
                                .await;
                            }
                        }
                        _ => {}
                    }
                }
                Event::Signal(None) | Event::Closed => {
                    return Err(session_closed());
                }
            }
        }
    }
    Ok(())
}

fn session_closed() -> zbus::Error {
    zbus::Error::Failure("The desktop closed the shortcut session.".into())
}

async fn request(
    portal: &Proxy<'_>,
    method: &str,
    token: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<Option<Options>> {
    let connection = portal.connection();
    let sender = connection
        .unique_name()
        .ok_or_else(|| zbus::Error::Failure("No D-Bus session bus name.".into()))?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let path = OwnedObjectPath::try_from(format!("{DESKTOP_PATH}/request/{sender}/{token}"))?;
    let request = Proxy::new(
        connection,
        DESTINATION,
        path.clone(),
        "org.freedesktop.portal.Request",
    )
    .await?;
    let mut responses = request.receive_signal("Response").await?;
    let handle: OwnedObjectPath = portal.call(method, body).await?;
    if handle != path {
        return Err(zbus::Error::Failure(format!(
            "Unexpected {method} request handle: {handle}"
        )));
    }
    let response = responses.next().await.ok_or_else(|| {
        zbus::Error::Failure(format!("The shortcut portal closed the {method} request."))
    })?;
    let (code, values): (u32, Options) = response.body().deserialize()?;
    match code {
        0 => Ok(Some(values)),
        1 => Ok(None),
        _ => Err(zbus::Error::Failure(format!(
            "{method} was rejected by the shortcut portal ({code})."
        ))),
    }
}

fn string_option(name: &str, value: impl Into<String>) -> (String, OwnedValue) {
    (name.into(), Str::from(value.into()).into())
}

fn trigger_description(shortcuts: &[(String, Options)]) -> Option<String> {
    let (_, properties) = shortcuts.iter().find(|(id, _)| id == DICTATION)?;
    let label = <&str>::try_from(properties.get("trigger_description")?)
        .ok()?
        .trim();
    (!label.is_empty()).then(|| label.to_owned())
}

async fn publish(events: &Sender<HotkeyAction>, status: ShortcutStatus) {
    let _ = events.send(HotkeyAction::ShortcutStatus(status)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_can_report_a_shortcut_without_assigned_keys() {
        let shortcuts = vec![(
            DICTATION.into(),
            Options::from([string_option("description", "Start or stop dictation")]),
        )];

        assert_eq!(trigger_description(&shortcuts), None);
    }

    #[test]
    fn portal_signal_uses_the_dictation_trigger_description() {
        let shortcuts: Shortcuts = vec![
            (
                "another-action".into(),
                Options::from([string_option("trigger_description", "Ctrl+F3")]),
            ),
            (
                DICTATION.into(),
                Options::from([string_option("trigger_description", "Press Ctrl+F8")]),
            ),
        ];
        let message = zbus::Message::signal(DESKTOP_PATH, SHORTCUTS, "ShortcutsChanged")
            .unwrap()
            .build(&(
                OwnedObjectPath::try_from("/org/freedesktop/portal/desktop/session/tdt").unwrap(),
                shortcuts,
            ))
            .unwrap();
        let (_, shortcuts) = message
            .body()
            .deserialize::<(OwnedObjectPath, Shortcuts)>()
            .unwrap();

        assert_eq!(
            trigger_description(&shortcuts).as_deref(),
            Some("Press Ctrl+F8")
        );
    }
}
