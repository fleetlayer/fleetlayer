-- The access policy grants by label (endpoint:<label>), so a label names one endpoint per tenant, whatever its case.
-- A database from before this had nothing stopping two: any later one is renamed `<label>-<id>` first, so this can't
-- fail.
UPDATE endpoints SET label = label || '-' || id
WHERE rowid NOT IN (SELECT MIN(rowid) FROM endpoints GROUP BY tenant, lower(label));
CREATE UNIQUE INDEX endpoints_tenant_label ON endpoints (tenant, lower(label));
