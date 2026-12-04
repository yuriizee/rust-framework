use crate::support::on_each_database;
use laravel::config::database::ConnectionConfig;
use laravel::db;
use laravel::model::{BelongsTo, HasMany, HasOne, ModelNotFound, create, model, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

/// Ids are numbered per tenant, so a product is `(id, tenant_id)`.
#[model]
pub struct Product {
    #[key]
    pub id: i64,
    #[key]
    pub tenant_id: i64,
    pub name: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A key of five columns, as a log table may have.
#[model(table = "audit_entries")]
pub struct AuditEntry {
    #[key]
    pub tenant_id: i64,
    #[key]
    pub user_id: i64,
    #[key]
    pub action: String,
    #[key]
    pub subject: String,
    #[key]
    pub sequence: i64,
    pub detail: String,
}

/// A product type, numbered per tenant like a product.
#[model]
pub struct ProductType {
    #[key]
    pub tenant_id: i64,
    #[key]
    pub id: i64,
    pub name: String,
    #[has_many(local_key = ["tenant_id", "id"], foreign_key = ["tenant_id", "product_type_id"])]
    pub order_details: HasMany<OrderDetail>,
    #[has_one(local_key = ["tenant_id", "id"], foreign_key = ["note_tenant_id", "note_type_id"])]
    pub note: HasOne<Option<OrderDetail>>,
}

/// An order line, which refers to its product type through the tenant and the type's id, so it
/// never reaches another tenant's type.
#[model]
pub struct OrderDetail {
    pub id: i64,
    pub tenant_id: i64,
    pub product_type_id: i64,
    pub note_tenant_id: Option<i64>,
    pub note_type_id: Option<i64>,
    #[belongs_to(foreign_key = ["tenant_id", "product_type_id"], owner_key = ["tenant_id", "id"])]
    pub product_type: BelongsTo<ProductType>,
    #[belongs_to(foreign_key = ["note_tenant_id", "note_type_id"], owner_key = ["tenant_id", "id"])]
    pub noted_type: BelongsTo<Option<ProductType>>,
}

fn app(connection: ConnectionConfig) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .create()
}

async fn create_tables() -> laravel::Result<()> {
    let connection = db::default_connection()?;
    connection
        .schema()
        .create("products", |table| {
            table.big_integer("id");
            table.big_integer("tenant_id");
            table.string("name");
            table.timestamps();
            table.primary(["id", "tenant_id"]);
        })
        .await?;
    connection
        .schema()
        .create("audit_entries", |table| {
            table.big_integer("tenant_id");
            table.big_integer("user_id");
            table.string("action");
            table.string("subject");
            table.big_integer("sequence");
            table.string("detail");
            table.primary(["tenant_id", "user_id", "action", "subject", "sequence"]);
        })
        .await?;
    connection
        .schema()
        .create("product_types", |table| {
            table.big_integer("tenant_id");
            table.big_integer("id");
            table.string("name");
            table.primary(["tenant_id", "id"]);
        })
        .await?;
    connection
        .schema()
        .create("order_details", |table| {
            table.id();
            table.big_integer("tenant_id");
            table.big_integer("product_type_id");
            table.big_integer("note_tenant_id").nullable();
            table.big_integer("note_type_id").nullable();
        })
        .await
}

/// Two tenants each have a product with id 1.
async fn two_tenants() -> laravel::Result<(Product, Product)> {
    let first = create!(Product {
        id: 1,
        tenant_id: 1,
        name: "First widget"
    })
    .await?;
    let second = create!(Product {
        id: 1,
        tenant_id: 2,
        name: "Second widget"
    })
    .await?;
    Ok((first, second))
}

async fn names() -> laravel::Result<Vec<(i64, String)>> {
    Ok(Product::query()
        .order_by(Product::tenant_id)
        .get()
        .await?
        .into_iter()
        .map(|product| (product.tenant_id, product.name))
        .collect())
}

async fn writes_match_every_key_column(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_tables().await?;
        let (mut first, second) = two_tenants().await?;

        update!(first { name: "Renamed" }).await?;
        assert_eq!(
            names().await?,
            [(1, "Renamed".to_owned()), (2, "Second widget".to_owned())]
        );

        let mut stale = Product::find((1, 2)).await?.unwrap();
        db::table("products")
            .filter(db::col("tenant_id").eq(2))
            .update(db::values! { name: "Changed elsewhere" })
            .await?;
        stale.refresh().await?;
        assert_eq!(stale.name, "Changed elsewhere");
        assert_eq!(
            first.fresh().await?.map(|product| product.name),
            Some("Renamed".to_owned())
        );
        assert!(stale.is(&second));
        assert!(!first.is(&second));

        first.delete().await?;
        assert_eq!(names().await?, [(2, "Changed elsewhere".to_owned())]);
        Ok(())
    })
    .await
}

async fn finds_take_the_key_struct_or_a_tuple(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_tables().await?;
        two_tenants().await?;

        let by_tuple = Product::find((1, 2)).await?.unwrap();
        assert_eq!(by_tuple.name, "Second widget");
        let by_struct = Product::find(ProductKey { id: 1, tenant_id: 1 }).await?.unwrap();
        assert_eq!(by_struct.name, "First widget");
        assert!(Product::find((2, 1)).await?.is_none());

        let found = Product::find_many([
            ProductKey::from((1, 2)),
            ProductKey::from((1, 1)),
            ProductKey::from((9, 9)),
        ])
        .await?;
        let mut tenants: Vec<i64> = found.iter().map(|product| product.tenant_id).collect();
        tenants.sort_unstable();
        assert_eq!(tenants, [1, 2]);

        let missing = Product::find_or_fail((7, 1)).await.unwrap_err();
        let missing = missing.downcast_ref::<ModelNotFound>().unwrap();
        assert_eq!(missing.key.as_deref(), Some("id=7, tenant_id=1"));

        assert_eq!(Product::destroy([ProductKey::from((1, 1))]).await?, 1);
        assert_eq!(names().await?, [(2, "Second widget".to_owned())]);
        Ok(())
    })
    .await
}

async fn a_key_may_have_five_columns(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_tables().await?;
        let entry = |sequence: i64, detail: &str| {
            create!(AuditEntry {
                tenant_id: 1,
                user_id: 7,
                action: "update",
                subject: "invoice",
                sequence,
                detail,
            })
        };
        entry(1, "first").await?;
        let mut second = entry(2, "second").await?;

        update!(second { detail: "amended" }).await?;
        let first = AuditEntry::find((1, 7, "update".to_owned(), "invoice".to_owned(), 1))
            .await?
            .unwrap();
        assert_eq!(first.detail, "first");
        let key = AuditEntryKey::from((1, 7, "update".to_owned(), "invoice".to_owned(), 2));
        assert_eq!(
            key.to_string(),
            "tenant_id=1, user_id=7, action=update, subject=invoice, sequence=2"
        );
        assert_eq!(AuditEntry::find(key).await?.unwrap().detail, "amended");
        Ok(())
    })
    .await
}

/// Each tenant has a product type with id 1, and a second tenant has one with id 2.
async fn product_types() -> laravel::Result<()> {
    for (tenant_id, id, name) in [(1, 1, "Hardware"), (2, 1, "Software"), (2, 2, "Services")] {
        create!(ProductType { tenant_id, id, name }).await?;
    }
    Ok(())
}

async fn belongs_to_matches_every_key_column(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_tables().await?;
        product_types().await?;
        for (tenant_id, product_type_id, note) in [(1, 1, None), (2, 1, Some((1, 1))), (2, 2, None)] {
            create!(OrderDetail {
                tenant_id,
                product_type_id,
                note_tenant_id: note.map(|(tenant, _)| tenant),
                note_type_id: note.map(|(_, id)| id),
            })
            .await?;
        }

        let details = OrderDetail::query()
            .with(OrderDetail::product_type)
            .with(OrderDetail::noted_type)
            .order_by(OrderDetail::id)
            .get()
            .await?;
        let types: Vec<&str> = details.iter().map(|detail| detail.product_type.name.as_str()).collect();
        assert_eq!(types, ["Hardware", "Software", "Services"]);
        let noted: Vec<Option<&str>> = details
            .iter()
            .map(|detail| detail.noted_type.as_ref().map(|noted| noted.name.as_str()))
            .collect();
        assert_eq!(noted, [None, Some("Hardware"), None]);

        let mut detail = OrderDetail::find(2).await?.unwrap();
        detail.load(OrderDetail::product_type).await?;
        assert_eq!(detail.product_type.name, "Software");

        let software = OrderDetail::query()
            .has_where(OrderDetail::product_type, ProductType::name.eq("Software"))
            .pluck(OrderDetail::id)
            .await?;
        assert_eq!(software, [2]);
        let noted = OrderDetail::query()
            .has(OrderDetail::noted_type)
            .pluck(OrderDetail::id)
            .await?;
        assert_eq!(noted, [2]);
        Ok(())
    })
    .await
}

async fn create_sets_every_foreign_key_column(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_tables().await?;
        product_types().await?;

        let services = ProductType::find((2, 2)).await?.unwrap();
        let detail = create!(OrderDetail { product_type: services }).await?;
        assert_eq!((detail.tenant_id, detail.product_type_id), (2, 2));
        assert_eq!(detail.product_type.name, "Services");

        let detail = create!(OrderDetail {
            product_type: ProductType {
                tenant_id: 3,
                id: 1,
                name: "Consulting"
            }
        })
        .await?;
        assert_eq!((detail.tenant_id, detail.product_type_id), (3, 1));
        assert_eq!(detail.product_type.name, "Consulting");
        assert_eq!(
            ProductType::find((3, 1)).await?.map(|kind| kind.name),
            Some("Consulting".to_owned())
        );
        Ok(())
    })
    .await
}

async fn has_many_matches_every_key_column(app: Application) -> laravel::Result<()> {
    app.scope(async || {
        create_tables().await?;
        product_types().await?;
        for (tenant_id, product_type_id) in [(1, 1), (2, 1), (2, 1), (2, 2)] {
            create!(OrderDetail {
                tenant_id,
                product_type_id
            })
            .await?;
        }
        create!(OrderDetail {
            tenant_id: 2,
            product_type_id: 2,
            note_tenant_id: 1,
            note_type_id: 1
        })
        .await?;

        let types = ProductType::query()
            .with(ProductType::order_details)
            .with(ProductType::note)
            .order_by(ProductType::tenant_id)
            .order_by(ProductType::id)
            .get()
            .await?;
        let details: Vec<Vec<i64>> = types
            .iter()
            .map(|kind| kind.order_details.iter().map(|detail| detail.id).collect())
            .collect();
        assert_eq!(details, [vec![1], vec![2, 3], vec![4, 5]]);
        let notes: Vec<Option<i64>> = types
            .iter()
            .map(|kind| kind.note.as_ref().map(|note| note.id))
            .collect();
        assert_eq!(notes, [Some(5), None, None]);

        let counts: Vec<u64> = ProductType::query()
            .with_count(ProductType::order_details)
            .order_by(ProductType::tenant_id)
            .order_by(ProductType::id)
            .get()
            .await?
            .iter()
            .map(|kind| kind.order_details.count())
            .collect();
        assert_eq!(counts, [1, 2, 2]);
        let busy = ProductType::query()
            .has_where(ProductType::order_details, OrderDetail::id.gt(2))
            .order_by(ProductType::tenant_id)
            .order_by(ProductType::id)
            .pluck(ProductType::name)
            .await?;
        assert_eq!(busy, ["Software", "Services"]);

        let software = ProductType::find((2, 1)).await?.unwrap();
        assert_eq!(software.order_details().count().await?, 2);
        let detail = create!(software.order_details() {}).await?;
        assert_eq!((detail.tenant_id, detail.product_type_id), (2, 1));
        assert_eq!(software.order_details().count().await?, 3);

        // A nested create fills every foreign key column of each line, and each line holds the
        // type it was created with.
        let created = create!(ProductType {
            tenant_id: 3,
            id: 1,
            name: "Consulting",
            order_details: [OrderDetail {}, OrderDetail {}],
        })
        .await?;
        let lines: Vec<(i64, i64, &str)> = created
            .order_details
            .iter()
            .map(|detail| {
                (
                    detail.tenant_id,
                    detail.product_type_id,
                    detail.product_type.name.as_str(),
                )
            })
            .collect();
        assert_eq!(lines, [(3, 1, "Consulting"), (3, 1, "Consulting")]);
        Ok(())
    })
    .await
}

on_each_database! {
    writes_match_every_key_column => "laravel_composite_writes",
    finds_take_the_key_struct_or_a_tuple => "laravel_composite_finds",
    a_key_may_have_five_columns => "laravel_composite_five_columns",
    belongs_to_matches_every_key_column => "laravel_composite_belongs_to",
    create_sets_every_foreign_key_column => "laravel_composite_create_parent",
    has_many_matches_every_key_column => "laravel_composite_has_many",
}
