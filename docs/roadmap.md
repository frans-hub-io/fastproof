# Roadmap

What FastProof does not do yet and is planned, without dates. Everything else on this site is available in the
current release; the [release notes](release-notes.md) say since when.

## Report formats

FastProof reads allure-results, JUnit XML, CTRF, Playwright JSON and the FastProof JSON report today, and takes
ReportPortal agents as they are. Planned: Cucumber JSON and Cucumber messages, JUnit Open Test Reporting, TRX,
xUnit v2 and OpenTelemetry test spans. See [Report formats](guide/formats.md#what-is-not-read-yet).

## Reporters

Own [reporters](guide/reporters.md) exist for Playwright, pytest, Vitest, Jest, Cypress, NUnit, xUnit v3,
JUnit 5 and TestNG, plus enhancers for the Allure adapters. Reporters for more frameworks follow, chosen by how
much today's writers lose (live results, retries as attempts, `traceparent`).

## Imports

The [Allure TestOps API import](guide/importing-test-cases.md#allure-testops-api-beta) leaves beta once it has
been confirmed on more real TestOps instances.

## Always

Stable releases with documented [upgrade notes](operations/upgrading.md), security fixes first, and the formats
in and out documented.
