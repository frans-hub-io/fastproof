#![no_main]
use fastproof_store::tm::QueryEntity;
use fastproof_store::tm::query::{compile::push_query, parser::parse_query, requirements::push_condition};
use sqlx::{Postgres, QueryBuilder};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let Ok(src) = std::str::from_utf8(data) else {
        return;
    };
    for entity in [QueryEntity::Cases, QueryEntity::Requirements] {
        if let Ok(q) = parse_query(entity, src) {
            let mut qb: QueryBuilder<Postgres> = QueryBuilder::new("select 1 from t where ");
            match entity {
                QueryEntity::Cases => push_query(&mut qb, uuid::Uuid::nil(), &q),
                QueryEntity::Requirements => {
                    let _ = push_condition;
                    push_query(&mut qb, uuid::Uuid::nil(), &q)
                }
            }
            let sql = qb.sql().as_str().to_string();
            assert!(!sql.contains(src) || src.len() < 3 || src.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' '), "raw input in SQL: {sql}");
        }
    }
});
