use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use async_channel::Sender;
use gtk::gio;
use gtk::glib;
use gtk::glib::variant::ObjectPath;
use gtk::prelude::*;

use crate::diagnostics::log;
use crate::ui::picker::{Answer, Call, Mode, Wanted};

const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.raf";
const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.impl.portal.FileChooser";
const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";
const INTROSPECTION: &str = r#"
<node>
  <interface name="org.freedesktop.impl.portal.FileChooser">
    <method name="OpenFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFile">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SaveFiles">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="s" name="title" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
  </interface>
  <interface name="org.freedesktop.impl.portal.Request">
    <method name="Close"/>
  </interface>
</node>
"#;
const CHOSEN: u32 = 0;
const CANCELLED: u32 = 1;

type Values = HashMap<String, glib::Variant>;
type Arriving = Arc<Mutex<HashSet<String>>>;

fn option<T: glib::variant::FromVariant>(options: &Values, name: &str) -> Option<T> {
    options.get(name)?.get()
}

fn file_name(mut bytes: Vec<u8>) -> OsString {
    if let Some(end) = bytes.iter().position(|byte| *byte == 0) {
        bytes.truncate(end);
    }
    OsString::from_vec(bytes)
}

fn path(options: &Values, name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(file_name(option(options, name)?));
    path.is_absolute().then_some(path)
}

fn filters(options: &Values) -> (Vec<glib::Variant>, usize) {
    let of_type = |name: &str, wanted: &str| {
        options
            .get(name)
            .filter(|value| value.type_().as_str() == wanted)
    };
    let mut filters: Vec<glib::Variant> = of_type("filters", "a(sa(us))")
        .map(|list| list.iter().collect())
        .unwrap_or_default();
    let current = of_type("current_filter", "(sa(us))");
    if filters.is_empty() {
        filters.extend(current.cloned());
    }
    let shown = filters.iter().position(|filter| Some(filter) == current);
    (filters, shown.unwrap_or(0))
}

fn parse_call(method: &str, parameters: &glib::Variant) -> Option<(String, Wanted)> {
    let (handle, _, parent, title, options) =
        parameters.get::<(ObjectPath, String, String, String, Values)>()?;
    let mut folder = path(&options, "current_folder");
    let mut name = option(&options, "current_name").unwrap_or_default();
    let mode = match method {
        "OpenFile" if option(&options, "directory") == Some(true) => Mode::Folders,
        "OpenFile" => Mode::Files,
        "SaveFile" => {
            if let Some(file) = path(&options, "current_file") {
                folder = file.parent().map(Path::to_path_buf);
                name = file.file_name()?.to_string_lossy().into_owned();
            }
            Mode::Save
        }
        "SaveFiles" => {
            let names: Vec<OsString> = option::<Vec<Vec<u8>>>(&options, "files")?
                .into_iter()
                .map(file_name)
                .collect();
            let plain = |name: &OsString| Path::new(name).file_name() == Some(name);
            if names.is_empty() || !names.iter().all(plain) {
                return None;
            }
            Mode::SaveInto(names)
        }
        _ => return None,
    };
    let (filters, filter) = filters(&options);
    let wanted = Wanted {
        mode,
        multiple: option(&options, "multiple").unwrap_or(false),
        title,
        parent,
        modal: option(&options, "modal").unwrap_or(true),
        accept_label: option(&options, "accept_label"),
        folder: folder.map(gio::File::for_path),
        name,
        filters,
        filter,
        choices: option(&options, "choices").unwrap_or_default(),
    };
    Some((handle.as_str().to_string(), wanted))
}

fn results(answer: Answer) -> Values {
    let mut results = Values::from([
        ("uris".to_string(), answer.uris.to_variant()),
        ("choices".to_string(), answer.choices.to_variant()),
    ]);
    if let Some(filter) = answer.filter {
        results.insert("current_filter".to_string(), filter);
    }
    results
}

fn follow(arriving: &Arriving, message: &gio::DBusMessage) {
    match message.interface().as_deref() {
        Some(INTERFACE) => {
            let handle = message.body().and_then(|body| body.try_child_value(0));
            if let Some(handle) = handle.as_ref().and_then(|handle| handle.str()) {
                arriving.lock().unwrap().insert(handle.to_string());
            }
        }
        Some(REQUEST_INTERFACE) => {
            if let Some(handle) = message.path() {
                arriving.lock().unwrap().remove(handle.as_str());
            }
        }
        _ => {}
    }
}

fn answer(
    connection: &gio::DBusConnection,
    request_interface: &gio::DBusInterfaceInfo,
    arriving: &Arriving,
    (handle, wanted): (String, Wanted),
    invocation: gio::DBusMethodInvocation,
    calls: &Sender<Call>,
) {
    let (reply, answer) = async_channel::bounded(1);
    let (close, closed) = async_channel::bounded(1);
    let request = connection
        .register_object(&handle, request_interface)
        .method_call(move |_, _, _, _, _, _, invocation| {
            invocation.return_value(None);
            let _ = close.try_send(());
        })
        .build();
    let request = match request {
        Ok(request) => request,
        Err(error) => return invocation.return_gerror(error),
    };
    let call = Call {
        wanted,
        reply,
        closed,
    };
    if arriving.lock().unwrap().remove(&handle) {
        let _ = calls.try_send(call);
    }
    let connection = connection.clone();
    glib::MainContext::ref_thread_default().spawn_local(async move {
        let answered = match answer.recv().await {
            Ok(answer) => (CHOSEN, results(answer)),
            Err(_) => (CANCELLED, Values::new()),
        };
        let _ = connection.unregister_object(request);
        invocation.return_value(Some(&answered.to_variant()));
    });
}

fn export(calls: Sender<Call>) -> Result<(), glib::Error> {
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let node = gio::DBusNodeInfo::for_xml(INTROSPECTION)?;
    let interface = |name: &str| {
        node.lookup_interface(name)
            .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::Failed, "missing interface"))
    };
    let request_interface = interface(REQUEST_INTERFACE)?;
    let arriving = Arriving::default();
    let followed = Arc::clone(&arriving);
    connection.add_filter(move |_, message, incoming| {
        if incoming {
            follow(&followed, message);
        }
        Some(message.clone())
    });
    connection
        .register_object(OBJECT_PATH, &interface(INTERFACE)?)
        .method_call(move |connection, _, _, _, method, parameters, invocation| {
            match parse_call(method, &parameters) {
                Some(call) => answer(
                    &connection,
                    &request_interface,
                    &arriving,
                    call,
                    invocation,
                    &calls,
                ),
                None => invocation.return_error(gio::DBusError::InvalidArgs, "Invalid arguments"),
            }
        })
        .build()?;
    gio::bus_own_name_on_connection(
        &connection,
        BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, _| {},
    );
    Ok(())
}

pub fn start(calls: Sender<Call>) {
    let serve = move || {
        let context = glib::MainContext::new();
        let served = context.with_thread_default(|| {
            export(calls)?;
            glib::MainLoop::new(Some(&context), false).run();
            Ok::<(), glib::Error>(())
        });
        if let Ok(Err(error)) = served {
            log::warn(
                "service",
                "the file picker for other apps is unavailable",
                &[("reason", &error)],
            );
        }
    };
    let _ = thread::Builder::new()
        .name("raf-portal".into())
        .spawn(serve);
}

#[cfg(test)]
mod tests {
    use super::*;

    const HANDLE: &str = "/org/freedesktop/portal/desktop/request/1_1/t";

    fn parameters(options: &[(&str, glib::Variant)]) -> glib::Variant {
        let options: Values = options
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect();
        let handle = ObjectPath::try_from(HANDLE.to_string()).unwrap();
        (handle, "org.example.App", "wayland:abc", "Pick", options).to_variant()
    }

    fn wanted(method: &str, options: &[(&str, glib::Variant)]) -> Wanted {
        parse_call(method, &parameters(options)).unwrap().1
    }

    fn filter(name: &str, pattern: &str) -> glib::Variant {
        (name, vec![(0u32, pattern)]).to_variant()
    }

    #[test]
    fn a_plain_open_asks_for_one_file_in_a_modal_window() {
        let (handle, wanted) = parse_call("OpenFile", &parameters(&[])).unwrap();
        assert_eq!(handle, HANDLE);
        assert_eq!(wanted.mode, Mode::Files);
        assert_eq!(wanted.title, "Pick");
        assert_eq!(wanted.parent, "wayland:abc");
        assert!(wanted.modal && !wanted.multiple);
        assert!(wanted.folder.is_none() && wanted.filters.is_empty());
    }

    #[test]
    fn a_close_counts_only_while_its_request_is_arriving() {
        let arriving = Arriving::default();
        let is_wanted = || arriving.lock().unwrap().remove(HANDLE);
        let send = |path: &str, interface: &str, method: &str, body: Option<glib::Variant>| {
            let message = gio::DBusMessage::new_method_call(None, path, Some(interface), method);
            if let Some(body) = body {
                message.set_body(&body);
            }
            follow(&arriving, &message);
        };
        let open = || send(OBJECT_PATH, INTERFACE, "OpenFile", Some(parameters(&[])));
        let close = || send(HANDLE, REQUEST_INTERFACE, "Close", None);
        open();
        assert!(is_wanted());
        open();
        close();
        assert!(!is_wanted());
        close();
        open();
        assert!(is_wanted());
    }

    #[test]
    fn open_reads_its_options() {
        let wanted = wanted(
            "OpenFile",
            &[
                ("directory", true.to_variant()),
                ("multiple", true.to_variant()),
                ("modal", false.to_variant()),
                ("accept_label", "_Pick".to_variant()),
                ("current_folder", b"/home/u/Music\0".to_vec().to_variant()),
            ],
        );
        assert_eq!(wanted.mode, Mode::Folders);
        assert!(wanted.multiple && !wanted.modal);
        assert_eq!(wanted.accept_label.as_deref(), Some("_Pick"));
        assert_eq!(wanted.folder.unwrap().uri(), "file:///home/u/Music");
    }

    #[test]
    fn the_current_filter_is_picked_from_the_list_or_used_alone() {
        let (pictures, text) = (filter("Pictures", "*.png"), filter("Text", "*.txt"));
        let list = glib::Variant::array_from_iter_with_type(
            pictures.type_(),
            [pictures.clone(), text.clone()],
        );
        let both = wanted(
            "OpenFile",
            &[("filters", list), ("current_filter", text.clone())],
        );
        assert_eq!((both.filters.len(), both.filter), (2, 1));
        let alone = wanted("OpenFile", &[("current_filter", text.clone())]);
        assert_eq!((alone.filters, alone.filter), (vec![text], 0));
        let wrong = wanted("OpenFile", &[("filters", "*.png".to_variant())]);
        assert!(wrong.filters.is_empty());
    }

    #[test]
    fn save_suggests_a_name_or_the_current_file() {
        let new = wanted("SaveFile", &[("current_name", "notes.txt".to_variant())]);
        assert_eq!((new.mode, new.name.as_str()), (Mode::Save, "notes.txt"));
        let again = wanted(
            "SaveFile",
            &[
                ("current_name", "other.txt".to_variant()),
                ("current_file", b"/srv/a b.txt\0".to_vec().to_variant()),
            ],
        );
        assert_eq!(again.name, "a b.txt");
        assert_eq!(again.folder.unwrap().uri(), "file:///srv");
    }

    #[test]
    fn save_files_takes_plain_names_only() {
        let files = |names: &[&[u8]]| {
            let names: Vec<Vec<u8>> = names.iter().map(|name| name.to_vec()).collect();
            parse_call("SaveFiles", &parameters(&[("files", names.to_variant())]))
        };
        let (_, wanted) = files(&[b"a.txt\0", b"b.txt\0"]).unwrap();
        assert_eq!(
            wanted.mode,
            Mode::SaveInto(vec!["a.txt".into(), "b.txt".into()])
        );
        for bad in [&b"../a.txt\0"[..], b"a/b\0", b"..\0", b"\0"] {
            assert!(files(&[bad]).is_none());
        }
        assert!(files(&[]).is_none());
    }

    #[test]
    fn unknown_methods_and_wrong_signatures_are_rejected() {
        assert!(parse_call("Delete", &parameters(&[])).is_none());
        assert!(parse_call("OpenFile", &"file:///tmp".to_variant()).is_none());
    }

    #[test]
    fn results_carry_the_files_the_choices_and_the_filter() {
        let answer = Answer {
            uris: vec!["file:///tmp/a.png".to_string()],
            choices: vec![("encoding".to_string(), "utf8".to_string())],
            filter: Some(filter("Pictures", "*.png")),
        };
        let results = results(answer);
        assert_eq!(results["uris"].type_().as_str(), "as");
        assert_eq!(results["choices"].type_().as_str(), "a(ss)");
        assert_eq!(results["current_filter"].type_().as_str(), "(sa(us))");
    }

    #[test]
    fn introspection_declares_every_method() {
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).unwrap();
        let interface = node.lookup_interface(INTERFACE).unwrap();
        for method in ["OpenFile", "SaveFile", "SaveFiles"] {
            assert!(interface.lookup_method(method).is_some());
        }
        let request = node.lookup_interface(REQUEST_INTERFACE).unwrap();
        assert!(request.lookup_method("Close").is_some());
    }
}
