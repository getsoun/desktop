// Which GPU the Wayland compositor renders on: the main device of zwp_linux_dmabuf_feedback_v1.
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_dmabuf_feedback_v1 as feedback, zwp_linux_dmabuf_v1 as dmabuf};

#[derive(Default)]
struct Asked {
    device: Option<u64>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Asked {
    fn event(_: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, queue: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            if interface == "zwp_linux_dmabuf_v1" && version >= 4 {
                registry.bind::<dmabuf::ZwpLinuxDmabufV1, _, _>(name, 4, queue, ()).get_default_feedback(queue, ());
            }
        }
    }
}
impl Dispatch<dmabuf::ZwpLinuxDmabufV1, ()> for Asked {
    fn event(_: &mut Self, _: &dmabuf::ZwpLinuxDmabufV1, _: dmabuf::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<feedback::ZwpLinuxDmabufFeedbackV1, ()> for Asked {
    fn event(asked: &mut Self, _: &feedback::ZwpLinuxDmabufFeedbackV1, event: feedback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let feedback::Event::MainDevice { device } = event {
            asked.device = device.try_into().ok().map(u64::from_ne_bytes);
        }
    }
}

/// PCI address like "0000:05:00.0". None on X11 and on compositors older than dmabuf v4
pub fn card() -> Option<String> {
    std::env::var_os("WAYLAND_DISPLAY")?;
    let connection = Connection::connect_to_env().ok()?;
    let mut queue = connection.new_event_queue();
    connection.display().get_registry(&queue.handle(), ());
    let mut asked = Asked::default();
    queue.roundtrip(&mut asked).ok()?; // globals
    queue.roundtrip(&mut asked).ok()?; // feedback
    let d = asked.device?;
    let (major, minor) = (((d >> 8) & 0xfff) | ((d >> 32) & !0xfff), (d & 0xff) | ((d >> 12) & !0xff)); // major() and minor() from libc
    let device = std::fs::canonicalize(format!("/sys/dev/char/{major}:{}/device", minor & 0xffff_ffff)).ok()?;
    Some(device.file_name()?.to_str()?.to_owned())
}
