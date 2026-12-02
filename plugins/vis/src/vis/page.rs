fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// The page served at `/vis`: one self-contained document - no CDN, no build step - so it works offline.
// Its stylesheet and script stay files of their own so they read, diff and lint as what they are.
pub fn page(root_label: &str) -> String {
    const HTML: &str = include_str!("../../assets/vis.html");
    const CSS: &str = include_str!("../../assets/vis.css");
    const JS: &str = include_str!("../../assets/vis.js");
    // inline, as a webview loads no image but a `data:` one
    const LOGO: &[u8] = include_bytes!("../../../../ccc.png");
    HTML.replace("__CCC_ROOT__", &esc(root_label))
        .replace("/*__CCC_VIS_CSS__*/", &CSS.replace("__CCC_LOGO__", &base64(LOGO)))
        // `<\/` keeps a `</script` inside the script from closing the element
        .replace("/*__CCC_VIS_JS__*/", &JS.replace("</script", "<\\/script"))
}

// bytes as base64, for an image the page carries inline
pub(super) fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        // a short last chunk fills out with `=`
        for i in 0..4 {
            out.push(if i <= chunk.len() { ABC[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}
