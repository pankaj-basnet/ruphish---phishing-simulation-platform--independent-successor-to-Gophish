-- Seed the built-in Viewer role idempotently.

INSERT INTO roles (slug, name, description)
VALUES (
    'viewer',
    'Viewer',
    'Read-only access to shared resources, campaigns, and results. Cannot create, edit, delete, import, preview, or send.'
)
ON DUPLICATE KEY UPDATE slug = slug;

INSERT INTO role_permissions (role_id, permission_id)
SELECT r.id, p.id
FROM roles r
JOIN permissions p ON p.slug = 'view_objects'
WHERE r.slug = 'viewer'
AND NOT EXISTS (
    SELECT 1 FROM role_permissions rp
    WHERE rp.role_id = r.id AND rp.permission_id = p.id
);