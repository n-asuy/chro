use ui_core::host::{
    Blob, Clipboard, Dialog, ExternalTarget, FileOperation, FileResult, HostError, PickKind,
    PickRequest, contract_tests,
};
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::CAPABILITIES;
use crate::test_support::sleep;

/// The file the test driver expects in its download directory afterwards.
const DOWNLOAD_NAME: &str = "host-web-download-check.txt";
const DOWNLOAD_CONTENTS: &[u8] = b"saved by the host-web browser test\n";

fn browser_file(name: &str, mime: &str, bytes: &[u8]) -> web_sys::File {
    let options = web_sys::FilePropertyBag::new();
    options.set_type(mime);
    web_sys::File::new_with_u8_array_sequence_and_options(
        &Array::of1(&crate::js::bytes_to_js(bytes)),
        name,
        &options,
    )
    .unwrap()
}

fn files_request(multiple: bool) -> PickRequest {
    PickRequest {
        title: "Attach".into(),
        kind: PickKind::Files {
            multiple,
            mime_types: vec!["text/markdown".into(), "image/png".into()],
        },
    }
}

/// The file input a pending pick placed on the page.
fn pending_input() -> HtmlInputElement {
    crate::js::document()
        .unwrap()
        .query_selector("input[type=file]")
        .unwrap()
        .expect("a pick puts a file input on the page")
        .unchecked_into()
}

fn file_inputs() -> u32 {
    crate::js::document()
        .unwrap()
        .query_selector_all("input[type=file]")
        .unwrap()
        .length()
}

#[wasm_bindgen_test]
async fn unknown_tokens_and_absent_capabilities_follow_the_host_contract() {
    let interaction = WebInteraction::new();
    contract_tests::interaction_rejects_unknown_file_tokens(&interaction, &CAPABILITIES).await;
    contract_tests::interaction_respects_capabilities(&interaction, &CAPABILITIES).await;
}

#[wasm_bindgen_test]
async fn a_granted_token_reads_its_file_until_released() {
    let interaction = WebInteraction::new();
    let contents = b"# picked";
    let picked = interaction.grant(browser_file("notes.md", "text/markdown", contents));
    assert_eq!(picked.name, "notes.md");
    assert_eq!(picked.mime, "text/markdown");
    contract_tests::interaction_file_token_lifecycle(&interaction, picked.token, contents).await;
}

#[wasm_bindgen_test]
async fn a_picked_file_lists_nothing_and_paths_are_never_granted() {
    let interaction = WebInteraction::new();
    let token = interaction
        .grant(browser_file("a.md", "text/markdown", b"a"))
        .token;
    assert!(matches!(
        interaction.file(FileOperation::List { token }).await,
        Err(HostError::InvalidInput(_))
    ));
    interaction
        .file(FileOperation::Release { token })
        .await
        .unwrap();
    assert_eq!(
        interaction.file(FileOperation::List { token }).await,
        Err(HostError::StaleHandle(token))
    );
    assert_eq!(
        interaction.grant_paths(vec!["/work/notes.md".into()]).await,
        Err(HostError::Unsupported),
        "a browser hands over file contents, never paths"
    );
}

#[wasm_bindgen_test]
async fn a_live_token_cannot_be_revealed_and_tokens_are_never_reused() {
    let interaction = WebInteraction::new();
    let first = interaction
        .grant(browser_file("a.png", "image/png", &[1]))
        .token;
    assert_eq!(
        interaction
            .file(FileOperation::Reveal { token: first })
            .await,
        Err(HostError::Unsupported)
    );
    interaction
        .file(FileOperation::Release { token: first })
        .await
        .unwrap();
    let second = interaction.grant(browser_file("b.bin", "", &[2])).token;
    assert!(second.0 > first.0);
    assert_eq!(
        interaction.grant(browser_file("c.bin", "", &[])).mime,
        "application/octet-stream"
    );
}

#[wasm_bindgen_test]
async fn a_pick_issues_tokens_for_the_chosen_files() {
    let interaction = WebInteraction::new();
    let pick = interaction.pick(files_request(true));
    let input = pending_input();
    assert!(input.multiple());
    assert_eq!(input.accept(), "text/markdown,image/png");
    // What the browser does once the user confirms the chooser.
    let chosen = web_sys::DataTransfer::new().unwrap();
    chosen
        .items()
        .add_with_file(&browser_file("one.md", "text/markdown", b"one"))
        .unwrap();
    chosen
        .items()
        .add_with_file(&browser_file("two.png", "image/png", &[137, 80]))
        .unwrap();
    input.set_files(chosen.files().as_ref());
    input
        .dispatch_event(&web_sys::Event::new("change").unwrap())
        .unwrap();

    let picked = pick.await.expect("pick").expect("files were chosen");
    assert_eq!(
        picked
            .iter()
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>(),
        ["one.md", "two.png"]
    );
    assert_eq!(
        interaction
            .file(FileOperation::Read {
                token: picked[1].token
            })
            .await,
        Ok(FileResult::Bytes(vec![137, 80]))
    );
    assert_eq!(file_inputs(), 0, "the input leaves the page with the pick");
}

#[wasm_bindgen_test]
async fn a_cancelled_or_dropped_pick_chooses_nothing() {
    let interaction = WebInteraction::new();
    let pick = interaction.pick(files_request(false));
    pending_input()
        .dispatch_event(&web_sys::Event::new("cancel").unwrap())
        .unwrap();
    assert_eq!(pick.await, Ok(None));

    let dropped = interaction.pick(files_request(false));
    assert_eq!(file_inputs(), 1);
    drop(dropped);
    assert_eq!(file_inputs(), 0);
}

#[wasm_bindgen_test]
async fn clipboard_text_and_png_images_round_trip() {
    // The async clipboard serves only the focused document; another test may
    // have left focus in a surface's frame.
    crate::js::window().unwrap().focus().unwrap();
    let interaction = WebInteraction::new();
    interaction
        .write_clipboard(Clipboard {
            text: Some("copied by host-web".into()),
            files: Vec::new(),
        })
        .await
        .expect("write text");
    let read = interaction.read_clipboard().await.expect("read");
    assert_eq!(read.text.as_deref(), Some("copied by host-web"));

    let png = include_bytes!("tests/one_pixel.png").to_vec();
    interaction
        .write_clipboard(Clipboard {
            text: None,
            files: vec![Blob {
                name: "pixel.png".into(),
                mime: "image/png".into(),
                bytes: png.clone(),
            }],
        })
        .await
        .expect("write image");
    let read = interaction.read_clipboard().await.expect("read image");
    let image = read
        .files
        .iter()
        .find(|blob| blob.mime == "image/png")
        .expect("an image");
    // The browser re-encodes clipboard images; it stays a decodable PNG.
    assert_eq!(&image.bytes[..8], &png[..8]);
}

#[wasm_bindgen_test]
async fn the_browser_clipboard_refuses_what_it_cannot_hold() {
    let interaction = WebInteraction::new();
    let jpeg = Blob {
        name: "photo.jpg".into(),
        mime: "image/jpeg".into(),
        bytes: vec![255, 216],
    };
    assert!(matches!(
        interaction
            .write_clipboard(Clipboard {
                text: None,
                files: vec![jpeg.clone()],
            })
            .await,
        Err(HostError::InvalidInput(_))
    ));
    assert!(matches!(
        interaction
            .write_clipboard(Clipboard {
                text: Some("both".into()),
                files: vec![jpeg],
            })
            .await,
        Err(HostError::InvalidInput(_))
    ));
}

#[wasm_bindgen_test]
async fn a_dialog_answers_with_the_clicked_button_or_none_on_escape() {
    let interaction = WebInteraction::new();
    let spec = Dialog {
        title: "Discard".into(),
        message: "Discard changes?".into(),
        buttons: vec!["Discard".into(), "Cancel".into()],
    };
    let answer = interaction.dialog(spec.clone());
    let document = crate::js::document().unwrap();
    let dialog: HtmlDialogElement = document
        .query_selector("dialog")
        .unwrap()
        .expect("a dialog")
        .unchecked_into();
    assert!(dialog.open());
    assert!(dialog.text_content().unwrap().contains("Discard changes?"));
    let buttons = dialog.query_selector_all("button").unwrap();
    assert_eq!(buttons.length(), 2);
    buttons
        .get(1)
        .unwrap()
        .unchecked_into::<web_sys::HtmlElement>()
        .click();
    assert_eq!(answer.await, Ok(Some(1)));
    assert!(document.query_selector("dialog").unwrap().is_none());

    let answer = interaction.dialog(spec.clone());
    let dialog = document.query_selector("dialog").unwrap().unwrap();
    dialog
        .dispatch_event(&web_sys::Event::new("cancel").unwrap())
        .unwrap();
    assert_eq!(answer.await, Ok(None));

    drop(interaction.dialog(spec));
    assert!(document.query_selector("dialog").unwrap().is_none());
}

#[wasm_bindgen_test]
fn external_links_are_validated_before_opening() {
    let interaction = WebInteraction::new();
    let open = |target| futures::executor::block_on(interaction.open_external(target));
    for raw in [
        "javascript:alert(1)",
        "https://user:secret@example.com/",
        "file:///etc/passwd",
        "https://exa mple.com/",
        "",
    ] {
        assert!(
            matches!(
                open(ExternalTarget::Url(raw.into())),
                Err(HostError::InvalidInput(_))
            ),
            "{raw:?}"
        );
    }
    // The driver disables the pop-up blocker; nothing listens on port 9.
    assert_eq!(
        open(ExternalTarget::Url("http://127.0.0.1:9/".into())),
        Ok(())
    );
    assert_eq!(
        open(ExternalTarget::File {
            server_path: "/work/a.md".into(),
            application: None,
        }),
        Err(HostError::Unsupported)
    );
}

#[wasm_bindgen_test]
async fn a_download_is_handed_to_the_browser() {
    let interaction = WebInteraction::new();
    interaction
        .save_download(Blob {
            name: DOWNLOAD_NAME.into(),
            mime: "text/plain".into(),
            bytes: DOWNLOAD_CONTENTS.to_vec(),
        })
        .await
        .expect("download");
    // The driver checks the file in its download directory after the run.
    sleep(100).await;
}
