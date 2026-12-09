#[rustfmt::skip]
macro_rules! all_states {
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
    };
}
