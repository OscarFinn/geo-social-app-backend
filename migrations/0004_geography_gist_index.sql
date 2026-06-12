CREATE INDEX idx_posts_location_geog ON posts USING GIST ((location::geography));
