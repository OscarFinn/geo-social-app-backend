-- Media moves from storing full public URLs to bare R2 object keys; reads now go
-- through a signed-access Worker rather than a public bucket URL.
ALTER TABLE posts RENAME COLUMN image_url TO image_key;
ALTER TABLE users RENAME COLUMN avatar_url TO avatar_key;
