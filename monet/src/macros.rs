#[rustfmt::skip]
macro_rules! state_combinations {
    ($name:ident) => {
        $name!(S1);
        $name!(S1, S2);
        $name!(S1, S2, S3);
        $name!(S1, S2, S3, S4);
        $name!(S1, S2, S3, S4, S5);
        $name!(S1, S2, S3, S4, S5, S6);
        $name!(S1, S2, S3, S4, S5, S6, S7);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18, S19);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18, S19, S20);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18, S19, S20, S21);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18, S19, S20, S21, S22);
        $name!(S1, S2, S3, S4, S5, S6, S7, S8, S9, S10, S11, S12, S13, S14, S15, S16, S17, S18, S19, S20, S21, S22, S23);
    };
}
