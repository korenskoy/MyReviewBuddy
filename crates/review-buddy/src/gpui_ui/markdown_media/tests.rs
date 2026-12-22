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
fn avatars_keep_their_size_on_failure_and_reuse_successful_downloads(app: &mut gpui::TestAppContext) {
    use gpui::{size, Context, Render, VisualTestContext};
    use review_buddy_core::{
        github::client::{GitHubClient, HttpRequest, HttpResponse, HttpTransport, StaticTokenProvider},
        PRRef,
    };
    use std::sync::Mutex;

    struct MockTransport(Mutex<Vec<String>>);
    impl HttpTransport for MockTransport {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
            assert!(request.bounded_media && request.header("Authorization").is_none());
            let found = !request.url.contains("/404?");
            self.0.lock().unwrap().push(request.url);
            Ok(HttpResponse {
                status: if found { 200 } else { 404 },
                body: if found { png_fixture(64, 64) } else { Vec::new() },
            })
        }
    }

    struct View(MarkdownMedia);
    impl Render for View {
        fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let p = Palette::for_window(w);
            div().flex().gap_1().children([
                ("header", "Mira", Some("https://avatars.githubusercontent.com/u/17?v=4")),
                ("reply", "Mira", Some("https://avatars.githubusercontent.com/u/17?s=96")),
                ("bot", "robot[bot]", Some("https://avatars.githubusercontent.com/in/27")),
                ("gone", "Kai", Some("https://avatars.githubusercontent.com/u/404")),
                ("missing", "Jules", None),
            ].map(|(id, author, url)| avatar(Some(&self.0), id, author, url, p)))
        }
    }

    let transport = Arc::new(MockTransport(Mutex::default()));
    let github = Arc::new(GitHubClient::with(
        transport.clone(),
        Arc::new(StaticTokenProvider::new("not-used")),
        "https://api.github.com",
    ));
    let detail = PRDetail::new(PRRef::new("demo", "fixture", 1), "pr", "title", "main", "topic", "", "");
    let (_, cx) = app.add_window_view(|_, _| View(MarkdownMedia::new(&detail, github)));
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, app| {
            window.refresh();
            window.draw(app).clear(app);
        });
        cx.run_until_parked();
    };
    draw(cx);
    let first = cx.debug_bounds("avatar-header").unwrap();
    draw(cx);
    assert_eq!(cx.debug_bounds("avatar-header").unwrap(), first);
    for id in ["avatar-image-header", "avatar-image-reply", "avatar-image-bot", "avatar-gone", "avatar-missing"] {
        assert_eq!(cx.debug_bounds(id).unwrap().size, size(px(20.), px(20.)), "{id}");
    }
    assert!(cx.debug_bounds("avatar-image-gone").is_none());
    assert!(cx.debug_bounds("avatar-image-missing").is_none());
    draw(cx);
    assert_eq!(transport.0.lock().unwrap().len(), 3);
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
            window.draw(app).clear(app);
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
