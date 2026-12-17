# Rebuild the README media

From the repository root, use Node 24 or newer and the Rust toolchain.

```sh
npm ci --prefix scripts
node scripts/node_modules/playwright/cli.js install chromium --only-shell
cargo build --locked --bin rdt
node scripts/art.mjs
node scripts/demo.mjs
```

The artwork script generates both SVG themes, runs SVGO and renders the
1280 × 640 social preview in Chromium with motion disabled. Change the
palette, motion or geometry in the script and regenerate.

The walkthrough starts the debug binary on an ephemeral loopback port using
an isolated synthetic share. Playwright opens and saves a sequence and
visits the software catalog and monitor. Sharp encodes the themed WebP
animations and stills. FFmpeg produces `target/demo-{light,dark}.mp4`.
Upload an MP4 through the GitHub editor to obtain a user-attachments URL
for the README comment. Keep the WebP fallback.

Use the Assets workflow to regenerate a downloadable preview on Linux.
After the first package push, check Package settings → Change visibility
and select Public. Set the repository social preview to `.github/social-preview.png`.
