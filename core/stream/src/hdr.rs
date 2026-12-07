#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HdrMetadata {
    /// RGB primaries and white point in units of 1/50,000.
    pub chromaticity: [u16; 8],
    pub max_display_luminance: u16,
    /// Minimum luminance in units of 0.0001 nit.
    pub min_display_luminance: u16,
    pub max_content_light_level: u16,
    pub max_frame_average_light_level: u16,
    pub max_full_frame_luminance: u16,
}

impl HdrMetadata {
    pub fn static_info_fields(self) -> [u16; 12] {
        let [rx, ry, gx, gy, bx, by, wx, wy] = self.chromaticity;
        [
            rx,
            ry,
            gx,
            gy,
            bx,
            by,
            wx,
            wy,
            self.max_display_luminance,
            self.min_display_luminance,
            self.max_content_light_level,
            self.max_frame_average_light_level,
        ]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HdrMode {
    pub enabled: bool,
    pub metadata: Option<HdrMetadata>,
}

impl HdrMode {
    pub(crate) fn from_control(payload: &[u8]) -> Option<Self> {
        let (&enabled, bytes) = payload.split_first()?;
        let enabled = enabled != 0;
        if !matches!(bytes.len(), 0 | 26) {
            return None;
        }
        let metadata = if enabled && bytes.len() == 26 {
            let mut fields = [0; 13];
            for (value, word) in fields.iter_mut().zip(bytes.as_chunks::<2>().0) {
                *value = u16::from_le_bytes(*word);
            }
            let [
                rx,
                ry,
                gx,
                gy,
                bx,
                by,
                wx,
                wy,
                maximum,
                minimum,
                max_cll,
                max_fall,
                full_frame,
            ] = fields;
            let chromaticity = [rx, ry, gx, gy, bx, by, wx, wy];
            (maximum > 0
                && maximum <= 10_000
                && chromaticity.iter().all(|&value| value <= 50_000)
                && chromaticity
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|&[x, y]| x != 0 || y != 0))
            .then_some(HdrMetadata {
                chromaticity,
                max_display_luminance: maximum,
                min_display_luminance: minimum,
                max_content_light_level: max_cll,
                max_frame_average_light_level: max_fall,
                max_full_frame_luminance: full_frame,
            })
        } else {
            None
        };
        Some(Self { enabled, metadata })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_control_accepts_sunshine_metadata_and_rejects_invalid_lengths() {
        let fields = [
            35400u16, 14600, 8500, 39850, 6550, 2300, 15635, 16450, 1000, 5, 800, 600, 400,
        ];
        let payload = std::iter::once(1)
            .chain(fields.into_iter().flat_map(u16::to_le_bytes))
            .collect::<Vec<_>>();
        let mode = HdrMode::from_control(&payload).unwrap();
        assert!(mode.enabled);
        let metadata = mode.metadata.unwrap();
        assert_eq!(metadata.static_info_fields(), fields[..12]);
        assert_eq!(metadata.max_full_frame_luminance, 400);
        assert_eq!(
            HdrMode::from_control(&[0]),
            Some(HdrMode {
                enabled: false,
                metadata: None
            })
        );
        assert!(HdrMode::from_control(&payload[..26]).is_none());
        assert_eq!(
            HdrMode::from_control(&[1; 27]).unwrap().metadata,
            Some(HdrMetadata {
                chromaticity: [257; 8],
                max_display_luminance: 257,
                min_display_luminance: 257,
                max_content_light_level: 257,
                max_frame_average_light_level: 257,
                max_full_frame_luminance: 257,
            })
        );
        let mut unknown = [0; 27];
        unknown[0] = 1;
        assert_eq!(
            HdrMode::from_control(&unknown),
            Some(HdrMode {
                enabled: true,
                metadata: None
            })
        );
    }
}
