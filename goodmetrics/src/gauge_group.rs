use std::{collections::HashMap, sync::Arc};

use crate::aggregation::Aggregation;
use crate::{
    gauge::Gauge,
    pipeline::{DimensionedMeasurementsMap, MeasurementAggregationMap},
};
use crate::{pipeline::DimensionPosition, types::Name};

/// Gauges grouped by a shared dimension position
#[derive(Debug, Default)]
pub struct GaugeGroup {
    // Owned here so a gauge whose handles are all dropped still has its last observations reported.
    dimensioned_gauges: HashMap<DimensionPosition, HashMap<Name, Arc<Gauge>>>,
}

impl GaugeGroup {
    /// Put get a shared gauge reference
    pub(crate) fn dimensioned_gauge<T>(
        &mut self,
        name: impl Into<Name>,
        dimensions: DimensionPosition,
        default: fn() -> T,
    ) -> Arc<Gauge>
    where
        T: Into<Gauge>,
    {
        self.dimensioned_gauges
            .entry(dimensions)
            .or_default()
            .entry(name.into())
            .or_insert_with(|| Arc::new(default().into()))
            .clone()
    }

    /// reset gauge group to 0's, returning the current aggregations
    ///
    /// Gauges with no handles left are dropped once their current aggregation is taken.
    pub fn reset(&mut self) -> DimensionedMeasurementsMap {
        let mut measurements = DimensionedMeasurementsMap::new();
        self.dimensioned_gauges
            .retain(|dimension_position, gauges| {
                let mut aggregations = MeasurementAggregationMap::new();
                gauges.retain(|name, gauge| {
                    // Checked before reading: a handle dropped after the read may have observed
                    // something the read missed, so that gauge waits for the next reset.
                    let has_handles = Arc::get_mut(gauge).is_none();
                    let aggregation = match gauge.as_ref() {
                        Gauge::StatisticSet(gauge) => gauge.reset().map(Aggregation::StatisticSet),
                        Gauge::Sum(gauge) => gauge.reset().map(Aggregation::Sum),
                        Gauge::Histogram(histogram_gauge) => histogram_gauge
                            .reset()
                            .map(Aggregation::ExponentialHistogram),
                    };
                    if let Some(aggregation) = aggregation {
                        aggregations.insert(name.to_owned(), aggregation);
                    }
                    has_handles
                });
                if !aggregations.is_empty() {
                    measurements.insert(dimension_position.to_owned(), aggregations);
                }
                !gauges.is_empty()
            });
        measurements
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::gauge::{sum_gauge, SumHandle};

    fn sum_handle(group: &mut GaugeGroup) -> SumHandle {
        SumHandle {
            gauge: group.dimensioned_gauge("calls", DimensionPosition::new(), sum_gauge),
        }
    }

    fn report(group: &mut GaugeGroup) -> Option<i64> {
        let measurements = group.reset();
        match measurements
            .get(&DimensionPosition::new())?
            .get(&Name::from("calls"))?
        {
            Aggregation::Sum(sum) => Some(sum.sum),
            other => panic!("expected a sum, got {other:?}"),
        }
    }

    #[test]
    fn a_dropped_gauge_reports_once_more_and_is_then_forgotten() {
        let mut group = GaugeGroup::default();
        let handle = sum_handle(&mut group);
        handle.observe(1);
        assert_eq!(Some(1), report(&mut group));

        handle.observe(2);
        drop(handle);
        assert_eq!(Some(2), report(&mut group));
        assert!(group.dimensioned_gauges.is_empty());
        assert_eq!(None, report(&mut group));
    }

    #[test]
    fn a_handle_made_again_before_the_report_continues_the_same_gauge() {
        let mut group = GaugeGroup::default();
        sum_handle(&mut group).observe(1);
        let handle = sum_handle(&mut group);
        handle.observe(2);
        assert_eq!(Some(3), report(&mut group));

        handle.observe(4);
        assert_eq!(Some(4), report(&mut group));
    }

    #[test]
    fn an_idle_gauge_is_kept_while_it_has_a_handle() {
        let mut group = GaugeGroup::default();
        let handle = sum_handle(&mut group);
        assert_eq!(None, report(&mut group));
        handle.observe(1);
        assert_eq!(Some(1), report(&mut group));
    }
}
