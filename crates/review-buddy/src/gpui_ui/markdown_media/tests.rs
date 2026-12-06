use super::*;
use image::{
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    ExtendedColorType, ImageEncoder,
};

fn png_fixture(width: u32, height: u32) -> Vec<u8> {
    let mut png = Vec::new();
    let pixels = [17, 34, 51, 255].repeat((width * height) as usize);
    PngEncoder::new(&mut png)
        .write_image(&pixels, width, height, ExtendedColorType::Rgba8)
        .unwrap();
    png
}

#[test]
fn decodes_a_static_thumbnail_and_bounds_the_input() {
    let png = png_fixture(1024, 512);
    let image = decode_image(&png).unwrap();
    assert_eq!((image.size(0).width.0, image.size(0).height.0), (512, 256));
    assert_eq!(&image.as_bytes(0).unwrap()[..4], &[51, 34, 17, 255]);
    let mut jpeg = Vec::new();
    JpegEncoder::new(&mut jpeg)
        .encode(&[17, 34, 51].repeat(4), 2, 2, ExtendedColorType::Rgb8)
        .unwrap();
    assert_eq!(decode_image(&jpeg).unwrap().size(0).width.0, 2);
    assert!(decode_image(&png_fixture(MAX_SOURCE_DIMENSION + 1, 1)).is_none());
    assert!(decode_image(&vec![0; MAX_IMAGE_BYTES + 1]).is_none());
    assert!(decode_image(b"<svg xmlns='http://www.w3.org/2000/svg' />").is_none());
}

#[cfg(feature = "gpui-test-support")]
#[gpui::test]
fn renders_a_batch_of_24_images_and_reads_each_only_once(app: &mut gpui::TestAppContext) {
    use gpui::{Context, Render};
    use review_buddy_core::{
        github::client::{
            GitHubClient, HttpRequest, HttpResponse, HttpTransport, StaticTokenProvider,
        },
        PRRef,
    };
    use std::sync::Mutex;

    struct MockTransport {
        png: Vec<u8>,
        requests: Mutex<Vec<String>>,
    }

    impl HttpTransport for MockTransport {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
            assert!(request.bounded_media);
            self.requests.lock().unwrap().push(request.url);
            Ok(HttpResponse {
                status: 200,
                body: self.png.clone(),
            })
        }
    }

    struct View(MarkdownMedia);

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().children((0..24).flat_map(|i| {
                let src = format!("shots/{i}.png");
                [
                    self.0.image(&src, "Screenshot", Some(150), None),
                    self.0.image(&src, "", Some(100), None),
                ]
            }))
        }
    }

    let transport = Arc::new(MockTransport {
        png: png_fixture(2, 1),
        requests: Mutex::default(),
    });
    let github = Arc::new(GitHubClient::with(
        transport.clone(),
        Arc::new(StaticTokenProvider::new("fake")),
        "https://api.github.com",
    ));
    let mut detail = PRDetail::new(
        PRRef::new("example", "product", 7),
        "pr",
        "title",
        "main",
        "topic",
        &"a".repeat(40),
        &"b".repeat(40),
    );
    detail.head_repo_name_with_owner = Some("example/product".into());
    let media = MarkdownMedia::new(&detail, github);
    let (_, cx) = app.add_window_view(|_, _| View(media.clone()));
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, app| {
            window.refresh();
            window.draw(app).clear();
        });
        cx.run_until_parked();
    };
    draw(cx);
    draw(cx);
    cx.update(|_, app| {
        let images = &media.cache(app).read(app).images;
        assert_eq!(images.len(), 24);
        assert!(images.values().all(|item| matches!(item, Some(Ok(_)))));
    });
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 24);
    assert_eq!(
        requests
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        24
    );
}
