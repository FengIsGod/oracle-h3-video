// Match yt-dlp's _get_available_at_timestamp for pre-content layouts.
// Track elapsed script preparation time separately for each player response.
use serde_json::Value;
use std::time::Duration;

fn millis(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

fn duration(content: &Value) -> u64 {
    let ad = &content["instreamVideoAdRenderer"];
    if let Some(ms) = millis(&ad["skipOffsetMilliseconds"]) {
        return ms;
    }
    ad["playerVars"]
        .as_str()
        .and_then(|s| {
            url::form_urlencoded::parse(s.as_bytes())
                .filter(|(k, _)| k == "length_seconds")
                .last()
                .and_then(|(_, v)| v.parse::<u64>().ok())
        })
        .unwrap_or_default()
        .saturating_mul(1000)
}

pub fn delay(page: &Value) -> Duration {
    let mut ms = 0u64;
    for row in page["adPlacements"].as_array().into_iter().flatten() {
        let ad = &row["adPlacementRenderer"];
        if ad["config"]["adPlacementConfig"]["kind"] == "AD_PLACEMENT_KIND_START" {
            ms = ms.saturating_add(duration(&ad["renderer"]));
        }
    }
    for row in page["adSlots"].as_array().into_iter().flatten() {
        let slot = &row["adSlotRenderer"];
        if slot["adSlotMetadata"]["triggerEvent"] != "SLOT_TRIGGER_EVENT_BEFORE_CONTENT" {
            continue;
        }
        let content = &slot["fulfillmentContent"]["fulfilledLayout"]["playerBytesAdLayoutRenderer"]
            ["renderingContent"];
        ms = ms.saturating_add(duration(content));
        for layout in content["playerBytesSequentialLayoutRenderer"]["sequentialLayouts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            ms = ms.saturating_add(duration(
                &layout["playerBytesAdLayoutRenderer"]["renderingContent"],
            ));
        }
    }
    if ms == 0 {
        Duration::ZERO
    } else {
        Duration::from_millis(ms.saturating_add(1000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_before_content() {
        let mut page = json!({"adPlacements":[{"adPlacementRenderer":{"config":{"adPlacementConfig":{"kind":"MID"}},"renderer":{"instreamVideoAdRenderer":{"playerVars":"length_seconds=9"}}}}]});
        assert_eq!(delay(&page), Duration::ZERO);
        page["adPlacements"][0]["adPlacementRenderer"]["config"]["adPlacementConfig"]["kind"] =
            json!("AD_PLACEMENT_KIND_START");
        assert_eq!(delay(&page), Duration::from_secs(10));
    }
    #[test]
    fn sequential_offsets() {
        let items = json!([{"playerBytesAdLayoutRenderer":{"renderingContent":{"instreamVideoAdRenderer":{"skipOffsetMilliseconds":"4500","playerVars":"length_seconds=20"}}}},{"playerBytesAdLayoutRenderer":{"renderingContent":{"instreamVideoAdRenderer":{"playerVars":"x=1&length_seconds=6"}}}}]);
        let content = json!({"playerBytesSequentialLayoutRenderer":{"sequentialLayouts":items}});
        let layout = json!({"playerBytesAdLayoutRenderer":{"renderingContent":content}});
        let page = json!({"adSlots":[{"adSlotRenderer":{"adSlotMetadata":{"triggerEvent":"SLOT_TRIGGER_EVENT_BEFORE_CONTENT"},"fulfillmentContent":{"fulfilledLayout":layout}}}]});
        assert_eq!(delay(&page), Duration::from_millis(11500));
    }
}
