pub mod builder;
pub mod context;
pub mod preview;
pub mod resolvers;
pub mod scalars;
pub mod subscription;
pub mod versions;

pub use builder::build_schema;
pub use context::SchemaContext;

pub type DynamicSchema = async_graphql::dynamic::Schema;

#[cfg(test)]
mod tests;
