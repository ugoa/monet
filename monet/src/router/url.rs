use std::rc::Rc;

use matchit::Params;

use crate::Request;

pub(crate) const NEST_TAIL_PARAM: &str = "__private__monet_nest_tail_param";
pub(crate) const NEST_TAIL_PARAM_WILDCARD: &str = "/{*__private__monet_nest_tail_param}";

pub(crate) const FALLBACK_PARAM: &str = "__private__monet_fallback";
pub(crate) const FALLBACK_PARAM_WILDCARD: &str = "/{*__private__monet_fallback}";

type PairParams = Vec<(Rc<str>, Rc<str>)>;

#[derive(Clone, Debug)]
pub(crate) enum UrlParams {
    PairParams(PairParams),
    InvalidUtf8Param { key: Rc<str> },
}

pub(super) fn insert_matched_params(req: &mut Request, params: &Params<'_, '_>) {
    if let Some(tail) = params.get(NEST_TAIL_PARAM) {
        req.insert_ext(MatchedNestedPath(tail.into()));
    }

    let current_params: Option<&mut UrlParams> = req.ext_mut();

    if let Some(UrlParams::InvalidUtf8Param { .. }) = current_params {
        return;
    }

    let pair_params: Result<PairParams, Rc<str>> = params
        .iter()
        .filter(|(key, _)| !key.starts_with(NEST_TAIL_PARAM))
        .filter(|(key, _)| !key.starts_with(FALLBACK_PARAM))
        .map(|(k, v)| {
            percent_decode(v)
                .map(|decoded| (Rc::from(k), decoded))
                .ok_or(Rc::from(k))
        })
        .collect();

    match (current_params, pair_params) {
        (None, Ok(params)) => {
            req.insert_ext(UrlParams::PairParams(params));
        }
        (Some(UrlParams::PairParams(current)), Ok(params)) => {
            current.extend(params);
        }
        (_, Err(invalid_key)) => {
            req.insert_ext(UrlParams::InvalidUtf8Param { key: invalid_key });
        }
        (Some(UrlParams::InvalidUtf8Param { .. }), _) => {
            unreachable!("we check for this state earlier in this method")
        }
    }
}

fn percent_decode<S>(s: S) -> Option<Rc<str>>
where
    S: AsRef<str>,
{
    percent_encoding::percent_decode(s.as_ref().as_bytes())
        .decode_utf8()
        .ok()
        .map(|decoded| decoded.as_ref().into())
}

#[derive(Clone, Debug)]
pub(crate) struct MatchedNestedPath(pub(crate) Rc<str>);

#[derive(Clone, Debug)]
pub struct MatchedPath(pub Rc<str>);
