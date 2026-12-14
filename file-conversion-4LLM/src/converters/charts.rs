//! DrawingML chart data shared by XLSX and PPTX.
//!
//! Both formats store charts as `c:chartSpace` XML. This parser reads the
//! chart type, title, series references, and the cached points that the file
//! already contains. It never recalculates data.

use quick_xml::Reader;
use quick_xml::events::{BytesEnd, Event};
use serde_json::{Value, json};

use crate::ooxml;

/// Stop reading cached chart points after this count.
pub(crate) const MAX_CACHED_POINTS: usize = 10_000;

pub(crate) struct ChartInfo {
    pub chart_type: String,
    pub title: Option<String>,
    pub series: Vec<Value>,
    pub cached_truncated: bool,
}

pub(crate) fn parse_chart(xml: &str) -> Result<ChartInfo, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut chart_type = String::new();
    let mut title = None;
    let mut title_buffer = String::new();
    let mut in_title = false;
    let mut series: Vec<Value> = Vec::new();
    let mut current: Option<ChartSeries> = None;
    let mut in_tx = false;
    let mut in_cat = false;
    let mut in_val = false;
    let mut in_cache = false;
    let mut in_format = false;
    let mut cached_truncated = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                let name = ooxml::local_name(&event);
                match name.as_str() {
                    "barChart" | "bar3DChart" | "lineChart" | "line3DChart" | "pieChart"
                    | "pie3DChart" | "doughnutChart" | "scatterChart" | "areaChart"
                    | "area3DChart" | "radarChart" | "bubbleChart" | "surfaceChart"
                    | "surface3DChart" | "stockChart" | "ofPieChart" => {
                        if chart_type.is_empty() {
                            chart_type = name.trim_end_matches("Chart").to_ascii_lowercase();
                        }
                    }
                    "title" => {
                        in_title = true;
                        title_buffer.clear();
                    }
                    "ser" => current = Some(ChartSeries::default()),
                    "tx" => in_tx = true,
                    "cat" | "xVal" => in_cat = true,
                    "val" | "yVal" => in_val = true,
                    "numCache" | "strCache" => in_cache = true,
                    "formatCode" => in_format = true,
                    _ => {}
                }
            }
            Ok(Event::Text(event)) => {
                let text = event.unescape().map_err(|error| error.to_string())?;
                if !in_format {
                    // The number format (for example "General") is not a point.
                    if in_title {
                        title_buffer.push_str(&text);
                    }
                    if let Some(series) = current.as_mut() {
                        if in_tx && series.name_ref.is_none() {
                            series.name_ref = Some(text.trim().to_string());
                        } else if in_cat && in_cache {
                            if series.cached_categories.len() < MAX_CACHED_POINTS {
                                series
                                    .cached_categories
                                    .push(text.trim().to_string());
                            } else {
                                cached_truncated = true;
                            }
                        } else if in_cat && series.category_ref.is_none() {
                            series.category_ref = Some(text.trim().to_string());
                        } else if in_val && in_cache {
                            if series.cached.len() < MAX_CACHED_POINTS {
                                series.cached.push(text.trim().to_string());
                            } else {
                                cached_truncated = true;
                            }
                        } else if in_val && series.value_ref.is_none() {
                            series.value_ref = Some(text.trim().to_string());
                        }
                    }
                }
            }
            Ok(Event::End(event)) => {
                let name = end_name(&event);
                match name.as_str() {
                    "title" => {
                        in_title = false;
                        let text = title_buffer.trim();
                        if !text.is_empty() && title.is_none() {
                            title = Some(text.to_string());
                        }
                    }
                    "ser" => {
                        if let Some(item) = current.take() {
                            series_json_push(&mut series, item);
                        }
                    }
                    "tx" => in_tx = false,
                    "cat" | "xVal" => in_cat = false,
                    "val" | "yVal" => {
                        in_val = false;
                        in_cache = false;
                    }
                    "numCache" | "strCache" => in_cache = false,
                    "formatCode" => in_format = false,
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(error.to_string()),
        }
    }

    Ok(ChartInfo {
        chart_type,
        title,
        series,
        cached_truncated,
    })
}

fn end_name(event: &BytesEnd<'_>) -> String {
    String::from_utf8_lossy(event.name().as_ref())
        .rsplit(':')
        .next()
        .unwrap_or_default()
        .to_string()
}

fn series_json_push(list: &mut Vec<Value>, current: ChartSeries) {
    list.push(json!({
        "name_ref": current.name_ref,
        "category_ref": current.category_ref,
        "value_ref": current.value_ref,
        "cached_categories": current.cached_categories,
        "cached": current.cached,
    }));
}

#[derive(Default)]
struct ChartSeries {
    name_ref: Option<String>,
    category_ref: Option<String>,
    value_ref: Option<String>,
    cached_categories: Vec<String>,
    cached: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scatter_axes_become_categories_and_values() {
        let xml = r#"<c:chartSpace><c:chart><c:plotArea><c:scatterChart><c:ser>
            <c:tx><c:strRef><c:f>Sheet1!$B$1</c:f></c:strRef></c:tx>
            <c:xVal><c:numRef><c:f>Sheet1!$A$2:$A$4</c:f><c:numCache>
                <c:pt idx="0"><c:v>1</c:v></c:pt>
                <c:pt idx="1"><c:v>2</c:v></c:pt>
            </c:numCache></c:numRef></c:xVal>
            <c:yVal><c:numRef><c:f>Sheet1!$B$2:$B$4</c:f><c:numCache>
                <c:pt idx="0"><c:v>10</c:v></c:pt>
                <c:pt idx="1"><c:v>20</c:v></c:pt>
            </c:numCache></c:numRef></c:yVal>
        </c:ser></c:scatterChart></c:plotArea></c:chart></c:chartSpace>"#;

        let info = parse_chart(xml).expect("chart diparse");
        assert_eq!(info.chart_type, "scatter");
        let series = &info.series[0];
        assert_eq!(series["category_ref"], "Sheet1!$A$2:$A$4");
        assert_eq!(series["value_ref"], "Sheet1!$B$2:$B$4");
        assert_eq!(series["cached_categories"], json!(["1", "2"]));
        assert_eq!(series["cached"], json!(["10", "20"]));
    }
}
