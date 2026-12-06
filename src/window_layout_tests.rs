use super::*;

#[test]
fn old_settings_stay_standard_and_layout_toggle_preserves_other_choices() {
    let old: Appearance = serde_json::from_str(
        r#"{"palette":"high_contrast_dark","font_size":"large","bar_style":"segmented","bar_thickness":"slim"}"#,
    ).unwrap();
    assert_eq!(old.layout_mode, LayoutMode::Standard);
    assert_eq!(old.font_px(), 13);
    let original_width = total_widget_width_for(1, LanguageId::English, old);
    let mut compact = old;
    compact.layout_mode = LayoutMode::Compact;
    let saved = serde_json::to_string(&compact).unwrap();
    let mut restored: Appearance = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored, compact);
    assert!(total_widget_width_for(1, LanguageId::English, restored) < original_width);
    restored.layout_mode = LayoutMode::Standard;
    assert_eq!(restored, old);
    assert_eq!(
        total_widget_width_for(1, LanguageId::English, restored),
        original_width
    );
}

#[test]
fn compact_layout_is_smaller_for_all_languages_fonts_and_provider_counts() {
    for language in LanguageId::ALL {
        for font_size in [FontSize::Standard, FontSize::Large] {
            let standard = Appearance {
                font_size,
                ..Appearance::default()
            };
            let compact = Appearance {
                layout_mode: LayoutMode::Compact,
                ..standard
            };
            for providers in 1..=3 {
                assert!(
                    total_widget_width_for(providers, language, compact)
                        < total_widget_width_for(providers, language, standard)
                );
            }
            assert!(compact.font_px() < standard.font_px());
            assert!(compact.icon_size() < standard.icon_size());
            assert!(compact.bar_width(10) < standard.bar_width(10));
            assert!(compact.bar_height() < standard.bar_height());
            assert!(compact.row_height() * 2 + sc(4) <= compact.widget_height());
        }
    }
}

// Uses the actual GDI renderer without opening or capturing any desktop window.
// Run alone because the process-wide test DPI is changed deliberately.
#[test]
#[ignore = "offscreen visual QA; run with --ignored --test-threads=1"]
fn render_layout_preview() {
    let output = std::env::var("CODEX_USAGE_PREVIEW_PATH").unwrap();
    let canvas_width = 1050i32;
    let canvas_height = 1250i32;
    let previous_dpi = CURRENT_DPI.load(Ordering::Relaxed);
    unsafe {
        let screen = GetDC(HWND::default());
        let dc = CreateCompatibleDC(screen);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: 40,
                biWidth: canvas_width,
                biHeight: -canvas_height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old_bitmap = SelectObject(dc, bitmap);
        std::slice::from_raw_parts_mut(bits as *mut u32, (canvas_width * canvas_height) as usize)
            .fill(0x00202020);
        let mut y = 12;
        for (dpi, language, weekly, font_size, bar_style, palette) in [
            (
                96,
                LanguageId::English,
                true,
                FontSize::Standard,
                BarStyle::Continuous,
                Palette::System,
            ),
            (
                96,
                LanguageId::English,
                false,
                FontSize::Standard,
                BarStyle::Continuous,
                Palette::System,
            ),
            (
                144,
                LanguageId::Russian,
                true,
                FontSize::Standard,
                BarStyle::Continuous,
                Palette::System,
            ),
            (
                192,
                LanguageId::SimplifiedChinese,
                true,
                FontSize::Standard,
                BarStyle::Continuous,
                Palette::System,
            ),
            (
                96,
                LanguageId::English,
                true,
                FontSize::Large,
                BarStyle::Segmented,
                Palette::HighContrastLight,
            ),
        ] {
            CURRENT_DPI.store(dpi, Ordering::Relaxed);
            for layout_mode in [LayoutMode::Standard, LayoutMode::Compact] {
                let appearance = Appearance {
                    layout_mode,
                    font_size,
                    bar_style,
                    palette,
                    ..Appearance::default()
                };
                let width = total_widget_width_for(1, language, appearance);
                let height = appearance.widget_height();
                let heading = format!("{layout_mode:?} | {language:?} | {}% | {} x {} px | {font_size:?} | {bar_style:?}", dpi * 100 / 96, width, height);
                println!("{heading}");
                let header_font = quota_text::create_font(14);
                let old_font = SelectObject(dc, header_font);
                let _ = SetTextColor(dc, COLORREF(0x00e8e8e8));
                let _ = SetBkMode(dc, TRANSPARENT);
                let header: Vec<u16> = heading.encode_utf16().collect();
                let _ = TextOutW(dc, 16, y, &header);
                SelectObject(dc, old_font);
                let _ = DeleteObject(header_font);
                y += 22;
                let (bg, text, accent) = appearance_colors(appearance, true);
                let track = Color::from_hex(if appearance.is_dark(true) {
                    "#454545"
                } else {
                    "#d4d4d4"
                });
                let green = provider_icons::codex_color(appearance.is_dark(true));
                let session_value = format!("100% \u{00b7} {}",
                    poller::detailed_countdown_from_secs(7920, language.strings()));
                let weekly_value = format!("61% \u{00b7} {} *",
                    poller::detailed_countdown_from_secs(4 * 86400 + 12 * 3600 + 34 * 60, language.strings()));
                let session = session_value.as_str();
                let weekly_text = weekly_value.as_str();
                let sample_dc = CreateCompatibleDC(screen);
                let sample_info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: 40,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut sample_bits = std::ptr::null_mut();
                let sample_bitmap = CreateDIBSection(
                    sample_dc,
                    &sample_info,
                    DIB_RGB_COLORS,
                    &mut sample_bits,
                    None,
                    0,
                )
                .unwrap();
                let old_sample_bitmap = SelectObject(sample_dc, sample_bitmap);
                paint_content(
                    sample_dc,
                    width,
                    height,
                    true,
                    appearance,
                    &bg,
                    &text,
                    &accent,
                    &track,
                    language,
                    language.strings(),
                    0.0,
                    session,
                    39.0,
                    weekly_text,
                    0.0,
                    session,
                    39.0,
                    weekly_text,
                    0.0,
                    session,
                    39.0,
                    weekly_text,
                    false,
                    true,
                    false,
                    true,
                    weekly,
                    &green,
                    &green,
                );
                let _ = BitBlt(dc, 16, y, width, height, sample_dc, 0, 0, SRCCOPY);
                SelectObject(sample_dc, old_sample_bitmap);
                let _ = DeleteObject(sample_bitmap);
                let _ = DeleteDC(sample_dc);
                y += height + 18;
                assert!(y < canvas_height);
            }
        }
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts(
            bits as *const u8,
            (canvas_width * canvas_height * 4) as usize,
        );
        let mut bmp = Vec::with_capacity(54 + pixels.len());
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&(54u32 + pixels.len() as u32).to_le_bytes());
        bmp.extend_from_slice(&[0; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&canvas_width.to_le_bytes());
        bmp.extend_from_slice(&(-canvas_height).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0; 24]);
        bmp.extend_from_slice(pixels);
        std::fs::write(output, bmp).unwrap();
        SelectObject(dc, old_bitmap);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(dc);
        ReleaseDC(HWND::default(), screen);
    }
    CURRENT_DPI.store(previous_dpi, Ordering::Relaxed);
}

#[test]
fn gdi_background_is_click_through_and_foreground_colors_are_preserved() {
    unsafe {
        let screen = GetDC(HWND::default());
        let dc = CreateCompatibleDC(screen);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: 40,
                biWidth: 12,
                biHeight: -10,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, bitmap);
        // An asymmetric RGB background catches confusion between DIB and COLORREF.
        let background = Color::new(17, 34, 51);
        let background_brush = CreateSolidBrush(COLORREF(background.to_colorref()));
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: 12,
                bottom: 10,
            },
            background_brush,
        );
        let foreground = Color::new(47, 201, 132);
        let bar_brush = CreateSolidBrush(COLORREF(foreground.to_colorref()));
        FillRect(
            dc,
            &RECT {
                left: 3,
                top: 3,
                right: 9,
                bottom: 7,
            },
            bar_brush,
        );
        let _ = GdiFlush();
        let original = std::slice::from_raw_parts(bits as *const u32, 120).to_vec();
        for layout_mode in [LayoutMode::Standard, LayoutMode::Compact] {
            let mut pixels = original.clone();
            prepare_layered_pixels(
                &mut pixels,
                background,
                Appearance {
                    layout_mode,
                    ..Appearance::default()
                },
            );
            assert_eq!(
                pixels[0], 0,
                "invisible top padding must not receive clicks"
            );
            assert_eq!(
                pixels[5 * 12 + 11],
                0,
                "invisible right padding must not receive clicks"
            );
            assert_eq!(
                pixels[5 * 12 + 5],
                0xff2f_c984,
                "visible bar must remain opaque and clickable"
            );
        }
        let mut contrast = original;
        prepare_layered_pixels(
            &mut contrast,
            background,
            Appearance {
                palette: Palette::HighContrastDark,
                ..Appearance::default()
            },
        );
        assert_eq!(
            contrast[0], 0xff11_2233,
            "a deliberately visible high-contrast backdrop stays visible"
        );
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap);
        let _ = DeleteObject(background_brush);
        let _ = DeleteObject(bar_brush);
        let _ = DeleteDC(dc);
        ReleaseDC(HWND::default(), screen);
    }
}
