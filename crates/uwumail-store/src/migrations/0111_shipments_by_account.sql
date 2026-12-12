-- Every account-scoped shipment lookup (count, list, delivery room check) used to scan the table.
CREATE INDEX shipments_by_account ON shipments (account_id, merged_into);
