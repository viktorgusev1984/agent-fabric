use super::*;
use calamine::{DataType, Reader, Xlsx};
use pipeline::Row;
use rust_xlsxwriter::{Format, FormatAlign, Workbook};

fn style(bg: u32, fg: u32, size: u16) -> Format {
    Format::new()
        .set_background_color(bg)
        .set_font_color(fg)
        .set_font_size(size)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
}
fn row_values(row: &Row) -> [V; 5] {
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%d %H:%M:%S").to_string();
    [
        row.project.into(),
        row.mr.into(),
        json!(row.first.map(fmt)),
        fmt(row.merged).into(),
        json!(row.hours),
    ]
}
const NA: &str = "Нет данных";
pub fn make(rows: &[Row], m: &V, summary: &str, header: &str) -> Result<Vec<u8>> {
    ensure!(
        releases::clean(header)? == header
            && pipeline::summary(m)? == summary
            && pipeline::equal(&pipeline::metrics(rows), m),
        "Ошибка сверки итогов XLSX"
    );
    ensure!(
        rows.len() <= 1_048_569
            && rows.iter().all(|r| r.project > 0
                && r.mr > 0
                && r.hours == r.duration()
                && r.hours.is_none_or(|h| h >= 0.)),
        "Ошибка строки XLSX"
    );
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet
        .set_name("Слияния")?
        .set_screen_gridlines(false)
        .set_freeze_panes(7, 2)?
        .set_landscape()
        .set_print_fit_to_pages(1, 0)
        .set_repeat_rows(0, 6)?;
    for (i, w) in [15, 14, 26, 26, 29].into_iter().enumerate() {
        sheet.set_column_width(i as u16, w)?;
    }
    for (i, h) in [
        38,
        24,
        25,
        32,
        42,
        8,
        if header.chars().count() > 40 { 84 } else { 39 },
    ]
    .into_iter()
    .enumerate()
    {
        sheet.set_row_height(i as u32, h)?;
    }
    let (navy, white, teal, pale) = (0x132e45, 0xffffff, 0x006a65, 0xebf5f4);
    let period = rows
        .first()
        .map(|r| format!("   /   {}", r.merged.format("%G-W%V")))
        .unwrap_or_default();
    sheet.merge_range(
        0,
        0,
        0,
        4,
        &format!("   GitLab   /   Еженедельный отчёт по слияниям{period}"),
        &style(navy, white, 17)
            .set_bold()
            .set_align(FormatAlign::Left),
    )?;
    sheet.merge_range(
        1,
        0,
        1,
        4,
        "    От первого коммита до слияния · календарные часы · время в UTC",
        &style(navy, 0xbcd5db, 10).set_align(FormatAlign::Left),
    )?;
    let totals = [
        (0, "Слито MR", "merged_count"),
        (2, "Среднее время, ч", "avg_hours"),
        (4, "Без длительности", "missing_duration_count"),
    ];
    let label = style(pale, teal, 10).set_bold();
    for (c, title, key) in totals {
        let mut value = style(pale, navy, 16).set_bold();
        if c == 2 {
            value = value.set_num_format("0.00");
        }
        if c < 4 {
            sheet
                .merge_range(2, c, 2, c + 1, title, &label)?
                .merge_range(3, c, 3, c + 1, "", &value)?;
        } else {
            sheet.write_with_format(2, c, title, &label)?;
        }
        if let Some(n) = m[key].as_f64() {
            sheet.write_with_format(3, c, n, &value)?;
        } else {
            sheet.write_with_format(3, c, NA, &value)?;
        }
    }
    sheet.merge_range(4, 0, 4, 4, summary, &style(white, navy, 11))?;
    for (c, s) in ["ID проекта", "MR", "Первый коммит", "Слияние", header]
        .into_iter()
        .enumerate()
    {
        sheet.write_with_format(6, c as u16, s, &style(teal, white, 11).set_bold())?;
    }
    let missing = style(0xfff2de, 0x8a4b0b, 11);
    for (i, r) in rows.iter().enumerate() {
        let pos = i as u32 + 7;
        sheet.set_row_height(pos, 23)?;
        let normal = style(if i % 2 == 0 { white } else { 0xf3f7fa }, navy, 11);
        let decimal = normal.clone().set_num_format("0.00").set_bold();
        for (c, v) in row_values(r).iter().enumerate() {
            let c = c as u16;
            if let Some(n) = v.as_f64() {
                sheet.write_with_format(pos, c, n, if c == 4 { &decimal } else { &normal })?;
            } else {
                sheet.write_with_format(
                    pos,
                    c,
                    v.as_str().unwrap_or(NA),
                    if v.is_null() { &missing } else { &normal },
                )?;
            }
        }
    }
    if !rows.is_empty() {
        sheet.autofilter(6, 0, 6 + rows.len() as u32, 4)?;
    }
    let data = book.save_to_buffer()?;
    let mut reader = Xlsx::new(std::io::Cursor::new(&data))?;
    let grid = reader.worksheet_range("Слияния")?;
    ensure!(
        grid.get_size() == (rows.len() + 7, 5)
            && grid[(6, 4)].get_string() == Some(header)
            && grid[(4, 0)].get_string() == Some(summary),
        "Ошибка структуры XLSX"
    );
    let check = |row, col, v: &V| -> Result<()> {
        let cell: &calamine::Data = &grid[(row, col)];
        let ok = if let Some(n) = v.as_f64() {
            cell.as_f64()
                .is_some_and(|x| (n - x).abs() <= 1e-10 * n.abs())
        } else {
            cell.get_string() == Some(v.as_str().unwrap_or(NA))
        };
        ensure!(ok, "Ошибка сверки XLSX");
        Ok(())
    };
    for (c, _, key) in totals {
        check(3, c as usize, &m[key])?;
    }
    for (i, r) in rows.iter().enumerate() {
        for (j, v) in row_values(r).iter().enumerate() {
            check(i + 7, j, v)?;
        }
    }
    Ok(data)
}
