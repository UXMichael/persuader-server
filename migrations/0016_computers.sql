-- Computers of users: the workbench on one of them works off the runs that its user gives it. It is a runner without a key,
-- which an administrator does not have to release, and which nobody else can use.

-- Whose computer it is; NULL for the runners of administrators. No foreign key: SQL Server allows only one path of cascades.
ALTER TABLE runners ADD user_id {uuid};
-- Its name for the user. `name` has to be unique among all, so a computer has its id there.
ALTER TABLE runners ADD label {key};
