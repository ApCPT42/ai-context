//! Chart data shared by DOCX, PPTX, and XLSX.
//!
//! Classic charts use `c:chartSpace` XML. Office 2016+ charts use
//! `cx:chartSpace` XML (`chartEx`). This parser reads the chart type, title,
//! series references, and the cached points that the file already contains.
//! It never recalculates data.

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
    if is_chart_ex(xml) {
        parse_chart_ex(xml)
    } else {
        parse_classic_chart(xml)
    }
}

/// True when the part contains chartEx elements that classic charts never use.
fn is_chart_ex(xml: &str) -> bool {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                let name = ooxml::local_name(&event);
                if name == "chartData" || name == "plotAreaRegion" {
                    return true;
                }
            }
            Ok(Event::Eof) | Err(_) => return false,
            Ok(_) => {}
        }
    }
}

fn parse_classic_chart(xml: &str) -> Result<ChartInfo, String> {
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

#[derive(Default)]
struct ExData {
    id: String,
    str_dims: Vec<ExDim>,
    num_dims: Vec<ExDim>,
}

#[derive(Default)]
struct ExDim {
    dim_type: String,
    formula: Option<String>,
    levels: Vec<Vec<String>>,
}

#[derive(Default)]
struct ExSeries {
    layout_id: String,
    data_id: Option<String>,
    name_formula: Option<String>,
    name_value: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExDimKind {
    Str,
    Num,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExSeriesField {
    NameFormula,
    NameValue,
}

/// Parse an Office 2016+ chart (`cx:chartSpace`). Data is stored once under
/// `cx:chartData`; each series links to one entry through `cx:dataId`.
fn parse_chart_ex(xml: &str) -> Result<ChartInfo, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut title: Option<String> = None;
    let mut title_buffer = String::new();
    let mut in_title = false;
    let mut in_plot_area = false;
    let mut chart_data_depth = 0usize;
    let mut in_data = false;
    let mut dim_kind: Option<ExDimKind> = None;
    let mut in_dim_formula = false;
    let mut dim_formula_buffer = String::new();
    let mut in_level = false;
    let mut point_buffer: Option<String> = None;
    let mut data_entries: Vec<ExData> = Vec::new();
    let mut series_entries: Vec<ExSeries> = Vec::new();
    let mut current_series: Option<usize> = None;
    let mut in_tx_data = false;
    let mut series_field: Option<ExSeriesField> = None;
    let mut series_field_buffer = String::new();
    let mut cached_truncated = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let name = ooxml::local_name(&event);
                match name.as_str() {
                    "chartData" => chart_data_depth += 1,
                    "data" if chart_data_depth > 0 => {
                        data_entries.push(ExData {
                            id: ooxml::attr(&event, "id").unwrap_or_default(),
                            ..ExData::default()
                        });
                        in_data = true;
                    }
                    "strDim" | "numDim" if in_data => {
                        let kind = if name == "strDim" {
                            ExDimKind::Str
                        } else {
                            ExDimKind::Num
                        };
                        if let Some(data) = data_entries.last_mut() {
                            let dim = ExDim {
                                dim_type: ooxml::attr(&event, "type").unwrap_or_default(),
                                ..ExDim::default()
                            };
                            match kind {
                                ExDimKind::Str => data.str_dims.push(dim),
                                ExDimKind::Num => data.num_dims.push(dim),
                            }
                            dim_kind = Some(kind);
                        }
                    }
                    "f" if dim_kind.is_some() => {
                        in_dim_formula = true;
                        dim_formula_buffer.clear();
                    }
                    "lvl" if dim_kind.is_some() => {
                        if let Some(dim) = current_dim_mut(&mut data_entries, dim_kind) {
                            dim.levels.push(Vec::new());
                        }
                        in_level = true;
                    }
                    "pt" if in_level => point_buffer = Some(String::new()),
                    "series" => {
                        series_entries.push(ExSeries {
                            layout_id: ooxml::attr(&event, "layoutId").unwrap_or_default(),
                            ..ExSeries::default()
                        });
                        current_series = Some(series_entries.len() - 1);
                    }
                    "txData" if current_series.is_some() => in_tx_data = true,
                    "f" | "v" if in_tx_data && current_series.is_some() => {
                        series_field = Some(if name == "f" {
                            ExSeriesField::NameFormula
                        } else {
                            ExSeriesField::NameValue
                        });
                        series_field_buffer.clear();
                    }
                    "dataId" if current_series.is_some() => {
                        set_series_data_id(
                            &mut series_entries,
                            current_series,
                            ooxml::attr(&event, "val"),
                        );
                    }
                    "plotArea" => in_plot_area = true,
                    "title" if !in_plot_area && title.is_none() && !in_title => {
                        in_title = true;
                        title_buffer.clear();
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(event)) => {
                let name = ooxml::local_name(&event);
                match name.as_str() {
                    "dataId" if current_series.is_some() => {
                        set_series_data_id(
                            &mut series_entries,
                            current_series,
                            ooxml::attr(&event, "val"),
                        );
                    }
                    "pt" if in_level => push_point(
                        &mut data_entries,
                        dim_kind,
                        String::new(),
                        &mut cached_truncated,
                    ),
                    _ => {}
                }
            }
            Ok(Event::Text(event)) => {
                let text = event.unescape().map_err(|error| error.to_string())?;
                if in_dim_formula {
                    dim_formula_buffer.push_str(&text);
                }
                if let Some(buffer) = point_buffer.as_mut() {
                    buffer.push_str(&text);
                }
                if in_title {
                    title_buffer.push_str(&text);
                }
                if series_field.is_some() {
                    series_field_buffer.push_str(&text);
                }
            }
            Ok(Event::End(event)) => {
                let name = end_name(&event);
                match name.as_str() {
                    "chartData" => chart_data_depth = chart_data_depth.saturating_sub(1),
                    "data" => in_data = false,
                    "strDim" | "numDim" => {
                        dim_kind = None;
                        in_dim_formula = false;
                        in_level = false;
                        point_buffer = None;
                    }
                    "f" if in_dim_formula => {
                        in_dim_formula = false;
                        let formula = dim_formula_buffer.trim();
                        if !formula.is_empty()
                            && let Some(dim) = current_dim_mut(&mut data_entries, dim_kind)
                            && dim.formula.is_none()
                        {
                            dim.formula = Some(formula.to_string());
                        }
                    }
                    "lvl" => {
                        in_level = false;
                        point_buffer = None;
                    }
                    "pt" => {
                        let text = point_buffer.take().unwrap_or_default();
                        push_point(&mut data_entries, dim_kind, text, &mut cached_truncated);
                    }
                    "txData" => in_tx_data = false,
                    "f" | "v" if series_field.is_some() => {
                        let field = series_field.take().expect("series field is active");
                        let value = series_field_buffer.trim();
                        if !value.is_empty()
                            && let Some(index) = current_series
                            && let Some(item) = series_entries.get_mut(index)
                        {
                            match field {
                                ExSeriesField::NameFormula if item.name_formula.is_none() => {
                                    item.name_formula = Some(value.to_string());
                                }
                                ExSeriesField::NameValue if item.name_value.is_none() => {
                                    item.name_value = Some(value.to_string());
                                }
                                _ => {}
                            }
                        }
                    }
                    "series" => current_series = None,
                    "plotArea" => in_plot_area = false,
                    "title" if in_title => {
                        in_title = false;
                        let text = title_buffer.trim();
                        if !text.is_empty() && title.is_none() {
                            title = Some(text.to_string());
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(error.to_string()),
        }
    }

    let has_pareto_line = series_entries
        .iter()
        .any(|item| item.layout_id.eq_ignore_ascii_case("paretoLine"));
    let chart_type = series_entries
        .iter()
        .find(|item| !item.layout_id.is_empty())
        .map(|item| {
            if item.layout_id.eq_ignore_ascii_case("paretoLine")
                || (item.layout_id.eq_ignore_ascii_case("clusteredColumn") && has_pareto_line)
            {
                "pareto".to_string()
            } else if item.layout_id.eq_ignore_ascii_case("clusteredColumn") {
                "histogram".to_string()
            } else {
                item.layout_id.to_ascii_lowercase()
            }
        })
        .unwrap_or_default();

    let column_data_ids: Vec<&str> = series_entries
        .iter()
        .filter(|item| !item.layout_id.eq_ignore_ascii_case("paretoLine"))
        .filter_map(|item| item.data_id.as_deref())
        .collect();
    let mut series: Vec<Value> = Vec::new();
    for item in &series_entries {
        // A Pareto chart repeats the columns as a line series on the same
        // data; keep the data once.
        if item.layout_id.eq_ignore_ascii_case("paretoLine")
            && item
                .data_id
                .as_deref()
                .is_some_and(|id| column_data_ids.contains(&id))
        {
            continue;
        }
        let data = item
            .data_id
            .as_deref()
            .and_then(|id| data_entries.iter().find(|entry| entry.id == id))
            .or_else(|| {
                if item.data_id.is_none() && data_entries.len() == 1 {
                    data_entries.first()
                } else {
                    None
                }
            });
        let category = data.and_then(|entry| {
            entry
                .str_dims
                .iter()
                .find(|dim| dim.dim_type.eq_ignore_ascii_case("cat"))
                .or_else(|| entry.str_dims.first())
        });
        let value = data.and_then(|entry| {
            entry
                .num_dims
                .iter()
                .find(|dim| dim.dim_type.eq_ignore_ascii_case("val"))
                .or_else(|| entry.num_dims.first())
        });
        let name_ref = item
            .name_value
            .clone()
            .filter(|value| !value.is_empty())
            .or_else(|| item.name_formula.clone());
        let entry = ChartSeries {
            name_ref,
            category_ref: category.and_then(|dim| dim.formula.clone()),
            value_ref: value.and_then(|dim| dim.formula.clone()),
            cached_categories: category
                .and_then(|dim| dim.levels.first())
                .cloned()
                .unwrap_or_default(),
            cached: value
                .and_then(|dim| dim.levels.first())
                .cloned()
                .unwrap_or_default(),
        };
        let encoded = json!({
            "name_ref": entry.name_ref,
            "category_ref": entry.category_ref,
            "value_ref": entry.value_ref,
            "cached_categories": entry.cached_categories,
            "cached": entry.cached,
        });
        if !series.contains(&encoded) {
            series.push(encoded);
        }
    }

    Ok(ChartInfo {
        chart_type,
        title,
        series,
        cached_truncated,
    })
}

fn current_dim_mut<'a>(
    data_entries: &'a mut [ExData],
    dim_kind: Option<ExDimKind>,
) -> Option<&'a mut ExDim> {
    let kind = dim_kind?;
    let data = data_entries.last_mut()?;
    match kind {
        ExDimKind::Str => data.str_dims.last_mut(),
        ExDimKind::Num => data.num_dims.last_mut(),
    }
}

fn set_series_data_id(
    series_entries: &mut [ExSeries],
    current_series: Option<usize>,
    value: Option<String>,
) {
    let Some(index) = current_series else {
        return;
    };
    let Some(value) = value else {
        return;
    };
    if let Some(item) = series_entries.get_mut(index)
        && item.data_id.is_none()
    {
        item.data_id = Some(value);
    }
}

fn push_point(
    data_entries: &mut [ExData],
    dim_kind: Option<ExDimKind>,
    text: String,
    cached_truncated: &mut bool,
) {
    let Some(dim) = current_dim_mut(data_entries, dim_kind) else {
        return;
    };
    let Some(level) = dim.levels.last_mut() else {
        return;
    };
    if level.len() < MAX_CACHED_POINTS {
        level.push(text.trim().to_string());
    } else {
        *cached_truncated = true;
    }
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

    #[test]
    fn chart_ex_waterfall_reads_title_and_cached_data() {
        let xml = r#"<cx:chartSpace xmlns:cx="http://schemas.microsoft.com/office/drawing/2014/chartex" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
            <cx:chartData>
                <cx:data id="0">
                    <cx:strDim type="cat">
                        <cx:f>Sheet1!$A$2:$A$4</cx:f>
                        <cx:lvl ptCount="3">
                            <cx:pt idx="0">Q1</cx:pt>
                            <cx:pt idx="1">Q2</cx:pt>
                            <cx:pt idx="2">Q3</cx:pt>
                        </cx:lvl>
                    </cx:strDim>
                    <cx:numDim type="val">
                        <cx:f>Sheet1!$B$2:$B$4</cx:f>
                        <cx:lvl ptCount="3" formatCode="General">
                            <cx:pt idx="0">10</cx:pt>
                            <cx:pt idx="1">20</cx:pt>
                            <cx:pt idx="2">15</cx:pt>
                        </cx:lvl>
                    </cx:numDim>
                </cx:data>
            </cx:chartData>
            <cx:chart>
                <cx:title><cx:tx><cx:rich><a:p><a:r><a:t>Penjualan</a:t></a:r></a:p></cx:rich></cx:tx></cx:title>
                <cx:plotArea>
                    <cx:plotAreaRegion>
                        <cx:series layoutId="waterfall">
                            <cx:tx><cx:txData><cx:f>Sheet1!$B$1</cx:f><cx:v>Nilai</cx:v></cx:txData></cx:tx>
                            <cx:dataId val="0"/>
                        </cx:series>
                    </cx:plotAreaRegion>
                    <cx:axis id="0"><cx:title><cx:tx><cx:rich><a:p><a:r><a:t>Axis</a:t></a:r></a:p></cx:rich></cx:tx></cx:title></cx:axis>
                </cx:plotArea>
            </cx:chart>
        </cx:chartSpace>"#;

        let info = parse_chart(xml).expect("chartEx diparse");
        assert_eq!(info.chart_type, "waterfall");
        assert_eq!(info.title.as_deref(), Some("Penjualan"));
        assert_eq!(info.series.len(), 1);
        let series = &info.series[0];
        assert_eq!(series["name_ref"], "Nilai");
        assert_eq!(series["category_ref"], "Sheet1!$A$2:$A$4");
        assert_eq!(series["value_ref"], "Sheet1!$B$2:$B$4");
        assert_eq!(series["cached_categories"], json!(["Q1", "Q2", "Q3"]));
        assert_eq!(series["cached"], json!(["10", "20", "15"]));
        let encoded = serde_json::to_string(&info.series).unwrap();
        assert!(!encoded.contains("General"), "{encoded}");
        assert!(!info.cached_truncated);
    }

    #[test]
    fn chart_ex_maps_histogram_pareto_and_other_layouts() {
        let data = r#"<cx:chartData><cx:data id="0">
            <cx:numDim type="val"><cx:f>Data!$B$2:$B$4</cx:f>
                <cx:lvl><cx:pt idx="0">1</cx:pt><cx:pt idx="1">5</cx:pt><cx:pt idx="2">9</cx:pt></cx:lvl>
            </cx:numDim>
        </cx:data></cx:chartData>"#;

        let histogram = format!(
            r#"<cx:chartSpace>{data}<cx:chart><cx:plotArea><cx:plotAreaRegion>
                <cx:series layoutId="clusteredColumn"><cx:dataId val="0"/></cx:series>
            </cx:plotAreaRegion></cx:plotArea></cx:chart></cx:chartSpace>"#
        );
        let info = parse_chart(&histogram).expect("histogram chartEx diparse");
        assert_eq!(info.chart_type, "histogram");
        assert!(info.series[0]["cached_categories"].as_array().unwrap().is_empty());
        assert_eq!(info.series[0]["cached"], json!(["1", "5", "9"]));

        let pareto = format!(
            r#"<cx:chartSpace>{data}<cx:chart><cx:plotArea><cx:plotAreaRegion>
                <cx:series layoutId="clusteredColumn"><cx:dataId val="0"/></cx:series>
                <cx:series layoutId="paretoLine"><cx:dataId val="0"/></cx:series>
            </cx:plotAreaRegion></cx:plotArea></cx:chart></cx:chartSpace>"#
        );
        let info = parse_chart(&pareto).expect("pareto chartEx diparse");
        assert_eq!(info.chart_type, "pareto");
        assert_eq!(info.series.len(), 1);

        let treemap = r#"<cx:chartSpace><cx:chartData><cx:data id="0">
            <cx:strDim type="cat"><cx:f>Data!$A$2:$B$3</cx:f>
                <cx:lvl><cx:pt idx="0">Jakarta</cx:pt><cx:pt idx="1">Bogor</cx:pt></cx:lvl>
                <cx:lvl><cx:pt idx="0">Selatan</cx:pt><cx:pt idx="1">Utara</cx:pt></cx:lvl>
            </cx:strDim>
            <cx:numDim type="val"><cx:f>Data!$C$2:$C$3</cx:f>
                <cx:lvl><cx:pt idx="0">50</cx:pt><cx:pt idx="1">25</cx:pt></cx:lvl>
            </cx:numDim>
        </cx:data></cx:chartData><cx:chart><cx:plotArea><cx:plotAreaRegion>
            <cx:series layoutId="treemap"><cx:dataId val="0"/></cx:series>
        </cx:plotAreaRegion></cx:plotArea></cx:chart></cx:chartSpace>"#;
        let info = parse_chart(treemap).expect("treemap chartEx diparse");
        assert_eq!(info.chart_type, "treemap");
        assert_eq!(
            info.series[0]["cached_categories"],
            json!(["Jakarta", "Bogor"])
        );
        assert_eq!(info.series[0]["cached"], json!(["50", "25"]));
    }
}
