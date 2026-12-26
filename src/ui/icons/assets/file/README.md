# Pre-desaturated `material-icon-theme` File Icons

These static SVG assets are derived from `material-icon-theme` (matching the vendor paths referenced in Paseo) and **pre-processed at build time**:

1. **OKLab chroma convergence (`ICON_CHROMA = 0.65`)**: every hex color is moved straight toward neutral while holding perceived lightness (`L`), so hue remains legible without competing against status badges, diff stats, and check indicators.
2. **Sanitized static markup**: each file is a minimal, self-contained SVG (`xmlns="http://www.w3.org/2000/svg"`, explicit `width`/`height`/`viewBox`, zero `<script>`, zero `<style>`, zero event handlers, zero external references).

Because toning and sanitization happen ahead of time, `FileIcon.tsx` performs **zero runtime XML parsing** and stays fully `wasm32` / offline bundle compatible.
