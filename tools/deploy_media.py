"""Deploy the media API independently, using existing provider Secrets."""
import argparse

import deploy

CHART = deploy.ROOT / "charts/media-service"
export = deploy.export_media


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--standalone", action="store_true",
                        help="Use only media.values.local.yaml, without Obsidian profiles")
    parser.add_argument("--check", action="store_true", help="Validate without deploying")
    args = parser.parse_args()
    deploy.deploy_releases([deploy.MEDIA], standalone=args.standalone, check=args.check, external_secrets=True)


if __name__ == "__main__":
    main()
