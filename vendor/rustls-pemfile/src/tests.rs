#[cfg(test)]
mod unit {
    use alloc::{format, vec};
    use std::prelude::v1::*;

    use crate::{Error, Item};

    #[test]
    fn skips_leading_junk() {
        assert_eq!(
            check_both(
                b"junk\n\
                    [DRACON_SECRET:YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IFgyNTUxOSAxSE5UQ0JtVS9xSTZBQTVQN3Z0OVI0c2t2OG1FdjMyV3lOY1A5YWc0S1hVClhCYmNLcXJ5dlY5TUFRUFV3djRYb1YvUlQrRFhBOHJjVlZ5ejJLUTlEa2sKLT4gWDI1NTE5IDBZTWJwT1phZi8vSUMvVE1rdEwvc25vSGJ3OW1WcUd2dVZUclp0TWErMk0KSklmc3JHWFFyT0lQci91bER1dm1DaVFuRGlZc09ScmdJbTJMR1JJZjNYOAotPiBYMjU1MTkgVjh0MWVOTm5XWVc1eEV4a1M1V3c4KzFvZjRxVWhJRllYN1FBZnVDc0ZpVQpDcjZCUlUzTk5tZEFSN2pEWlZYYVdFZ3lySWtQZzB5TUlMV1RXeWZDSHVFCi0+IFgyNTUxOSBtcWhTTXNEdjh6REFZUVB6QnFkSzRYeWpNaGY1SzI1cjkzcHhtdUhwWWdRCkM3akdSNXFuMVpUUHA3Q3JkZHIzY2wrMlNTN042MjVZeVNsU21xQlM4RGMKLT4gWDI1NTE5IDhuVUlGRXJheTlpNzF6bUhac2R6eG1PQjBSaXhsczNyMmJRQVRXSXEvbm8KTTZ2QWRZclJOcCtVRmRnd1pYc1VCcERkMTRLWDRuSlY2SU9uS21TWW9qWQotPiBSLWdyZWFzZQpwUjdJVWMxR3ZEY2FreUt5b1pZUVU3cllla1VtTSsrNXdQeEkxbnk2SkVVWm5CSkVtd1FNZmJ4dFl0S2crZ3g5CjR4bUttUE0KLS0tIFVxYXM5cGYrTGQ4OEdYaUVSOGFIMXRDdFAvd3g1bmM2NFAvdWRNdWtyZTgK1JoRl9WXvBMXLCBGCPH96zA17/nGm6a8frW4afJA2RWnLSBXHMo6ujw8nd8lyEyY0LpbEVJCpL7jAcb2CsYqD36pjvn6WulxY63RdHoWn6hVxuf9Fnvd/BfMjJhGagPb8A+rqfk89RL983haVVjmQ7Lvf/N6I8kSygKTsUT+XJtwJ4zB+EeGrZP7oB279Q==]\n"
            ),
            vec![Item::Pkcs1Key(vec![0xab].into())]
        );
    }

    #[test]
    fn skips_trailing_junk() {
        assert_eq!(
            check_both(
                b"[DRACON_SECRET:YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IFgyNTUxOSBBbitOK1ZIZEpvUmtCT0o1QzZFdE5tbjlrMmVRRHU1UUthQmRLS2Q5MXlnCk1mTWgwVHFGSTJETndzemxNSmpudTVLUmhYYUlFRXZOd0ZtMmtvSlNvN0UKLT4gWDI1NTE5IEQ3cENEald3ZXVHZTVQZ21RS0NGMlVlVUpuZnBSa3UzdXIxNzlvMm9keEUKcU54WWpPaEFndTNrb3hHaW5nZkFrT25iUWRQb3ZOVldFWlpNYVNwVnhONAotPiBYMjU1MTkgenducXFkaGs4bXFaVzhHOEFWRE9PQ2hYeWpsNGwyRDZibGZTN2dZa2hTNApvZkNLYlM5VDZodU1DUUNWQnhvNzV1L3B4MlpSTjJ3UnM5NDdVM3RRcXMwCi0+IFgyNTUxOSBaaVJwZTlvTnF6Ui9DYjBESmg3Z0dVKzNCd3kxNldVOXpuYUJEdkVhNUVJClFPdGFCdXI4cWE2TVA2Sm83c1FYRUFxb2Z3OUlrZThMM0UyWUtsQnU5NjAKLT4gWDI1NTE5IEpFTDFvb0w2bHpWZ0liYk9SSE5CSVFLME9xd01EM1lRYXVzNkdmaVlnVjgKb3JwZVRsM0hEcHBxdmY0L0VPSEVYK24zN3RnSGt3QllacjFncTB6bkQrVQotPiBWNUw5LWdyZWFzZQoyMnkvdFdkbkRaSlB1L0w0NGtuOGluVkU4Y01IMUx4ak5HS29IOUI2LzVncUdxaWhVb0c2WnRuYU1LM1NoWUMvCldxdS93QnNtY2lsb05EengKLS0tIDVXUWNCL1lESmpuaGthZ0lLdk5rbkhCMnNtY3RDZ01zVlpIQk9sVnQvdVkKdbK1vjHX+ezvah69xFcZctSTqLM6dxjA2fUnDWJ2KyoV9P106C6maaItFO6vxISPO2FA/bYYyvDs8QlpA5D9+QpaDdjav0xUEk143QynYM0SfRwTBl6XQBheLwUykjAFW0EhRDkEtXHGkAs55abFbZh5P/dwYsBdgiMfawlEVz85chAfxDwqWdl38VlfDA==]\n\
                    junk"
            ),
            vec![Item::Pkcs1Key(vec![0xab].into())]
        );
    }

    #[test]
    fn skips_non_utf8_junk() {
        assert_eq!(
            check_both(
                b"\x00\x00\n\
                    [DRACON_SECRET:YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IFgyNTUxOSBpNE4vNmJTUFZjdjM2TFl2ZS85SDdoL3VDWktsS2o3Y3I0NmxMQ0dNckdjCmxOTnJpZFdRSlVES3lEeVdaZ3lzNGNHQ3FaRlBlK1RRZ1lTSjJYL21VN3MKLT4gWDI1NTE5IGc2SHBBSm9QS2lIUWE3YWIrM2o4d1ArR053TlNRWFpsRXJYOVBLS2VRbkEKRUs3TndMK3dTdmg4U2R5ZUkxN1J5NGVLTTF2bEsvY2Z2V2k3MldhaGY2dwotPiBYMjU1MTkgVW5QdzZiUEFTcTd3dDRVeWFhOUJnL1dzU0l4VjEvVzhleXd1VGJuK2lGbwpTbkRYd2ZwTmptK05ERWtMc1I3NFM4ZEpMaE5lMm1zWTI0Ymd2b2svQmJzCi0+IFgyNTUxOSBhU0NzQmdNd1FsUVBqYVBWUHQ2MzZIdFY0ZVluWUZ6ZTJqRThwcHM4bURRCmVNMGF6VXByNDhycVhVZkFsK1RHbVVIQWFuNkhuaDhGMEd4MG5LdG5TMVUKLT4gWDI1NTE5IDlJR1RxY01BQVZ3WmswL0crZXdjRURJbXh4NmJxUW5qRDhabTk2Rk5QUWcKZUx6aDNQNzF3L2xVTHg5eGRVUXJIQjFyRmp5YkFremFpYVpQSzdscDU2ZwotPiB3PChVKlprLWdyZWFzZSBMZSBpPUxLTj1RSSAkUUN2W3tOXwozQ21rc1dLT09QNnBxcFNVckRkRCtqdGwyQ3ZuVnFobGtHV25iOGdyMENWcWpJTHBBNGs4ZnNpQmo1NXVKNmFECksvQ3dHUUYvYVZ3c3lnYnNPWlA3U3UwNENsRTcKLS0tIDduRVd5M1A4b2hVWFNDMTVub1YrK2U0WWkvNi8zRUZRMzA0UVhQajF5V1EKK1Fw7VUqxNXOmWZNqsBBGwoLcbmleMv3kSUrymTPZs6czKEWa4AJ+321JG7ADyECVMJqGwuDF777qjEqbn5xdYuY3WqS156N2s6W51CuayateNP06FOnetkXbvqj8ac0YWHj/TBRpBwjkja9aKsT+OdF7cpwGrCOhNIJ5zAdZ8cGUXPZpQzWly4868+mgg==]\n
                    \x00\x00"
            ),
            vec![Item::Pkcs1Key(vec![0xab].into())]
        );
    }

    #[test]
    fn rejects_invalid_base64() {
        let input = b"[DRACON_SECRET:YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IFgyNTUxOSBWbXEwU3U2YldKMGhpWmdLRytOblFqZTVRVTNXU05qOGI1L3U2RTFUalFRCnpNWE1RdXJEQ1BlWjUrY0ZnRHNRQ1VPb3A5M0ZZaE9ySEZBdENjMnpCbTQKLT4gWDI1NTE5IFhiaktlVlJmRCtmMFpuNFFSd3RiQTlZOGlEQi9udnlJR2U3M0JMZTRNbEUKWi9wclFPdVRRYU1BVVYya3pOSXZ3M2ZhZEwrd2tieUpKNEJkOHdzZE5BVQotPiBYMjU1MTkga0U4NzZrSDl1RklsVGVQVWIvV2FzK3RHOXJ5NmJ3SHduU1FmNEZNdFZRdwpXeXUya0dwcEFyb2czelZRUExjV2lydlBSck9TREhIMEhVV21IUzIxQ2NjCi0+IFgyNTUxOSBSc1hadjlCNmJvT2VEc1B2UXZaN1hTV2g4UEJGZUdwV3VPdjg0Z2JPcGlvCjNSVlVETjlod3VSeVcvdXVNY2NSSlZId1l0RXkwWFVEaEJycUNDSDBsK3MKLT4gWDI1NTE5IEl2V25reStHT3NRaUYrcVBVcit6N0hGSWxQZmVxZVZ2aUZuSm0yQWhOUkEKdW9MRHdGNzBlb2NlOEFscWdTdzVUbWJBR1RVN0crZktIUXB6OERBQ1g1NAotPiB7dF4tLWdyZWFzZSBZIHFae2ggR10tcCBncSlyJEsKSWdoNzFReWl6eXRZa1k2RkpXY3R2dXg4NUpRQ2JMSUdKQmllR0NsdVpXUzRrWXdmbFArRlNGalFvSWNhV2Z5NwpDb2FNNTFacAotLS0gSGpvZmpXTDV1ZFhhK2ZlNzA2ZjFxZmJBRCtzakJBNEg1ajduQThWc0FZNApq5Co37rEa9ZFY+cKi2x3aQC/kCly8jZQ72VjYkUGqJlake2g5Tzshtvr/S3h0LichLgzTtYkEpQz+FjmzgHCS2JVfuxZYr7TspOgvn+fz7XZPcWAzRHL+KMY9vsPXbRgnGQ4jglQgOo2l+5pIGwPjwbXO7MuMzdG2bzBn1rwyGBzAWjYB3nc/09JZUfr5ZQHTPIWJGlOpSqawpJ5vDVo=]\n";
        assert_eq!(
            format!("{:?}", check_io(input)),
            "Err(Custom { kind: InvalidData, error: \"InvalidTrailingPadding\" })"
        );
        assert!(matches!(check_slice(input), Err(Error::Base64Decode(_))));
    }

    #[test]
    fn rejects_unclosed_start_section() {
        let input = b"[DRACON_SECRET:YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IFgyNTUxOSBGMTdsWHJpcUIvYXAxa0pyS0VFV3k0clpzMVVtZml5RlVTRWJEKzJJaEcwClo3S2xzYnB5K0tWdTdoSCthZmZHV0tkdWVlWnlxRHhENzBLWXJPcGJPdmcKLT4gWDI1NTE5IGhJODJMcURGOWFKMmdXK1dURlY0a3RyaC92cVUxZEMxUWRkeC9MUk1EU1kKOWNWMUhvSnRlNkRYbUxqMVRDM3NXbk5aSERDb21wM3A4YW16ak1jQnZXNAotPiBYMjU1MTkgTUdzaWozSENVZCtWSjE0VmxodHU4UGc5UXdsK1B4Q21wTWZLYithUVZuRQpyZE54d29ZMDhRaHNESXExQWtyQnJ6ampOVGxLUUdFSEZSQy9pTXFJU2pnCi0+IFgyNTUxOSB4RXNFUzZFRzVpQ0ZWQTM4Q0tlcW41QVFBcHJlYktNd3BWWUxORmsvZnlrCnZydTIrbUtlTjkrN0dlZ2I5TjRRcTBEaGY1UDhDWHBrL1Z2eVFRRyt2Q3MKLT4gWDI1NTE5IGtzUnVHcWE0QXBEa1IvK1J5NVBTTnRtY0xDRGlUc0JJclZ2VTNZQVNCa3MKNGNvYm5PZGFJbjcwRjU1aWxreEcyc2N5NkhrTnIvYmxvWHpWMWZsSWRvbwotPiBVdlk+PTstZ3JlYXNlIFBYfDJ8JjsgN2poJmczCm5JTTUvRDZ4Uzg2d0NPRlBYcGFLUHNiVFpVTEd0SzhpRFg4ZjViSnUKLS0tIG1Cc2JrcGVCSnIxOXlydm9MOVdsMlpnVzZSQVN2ZWswUWxva0V3R3pNamMKvvuFXFVPxtaHodgpMRgG/ZriLTMAmk/FHUwL8+iE7j6Hi36Pvdswf8eoOWYqIXzPp3OUIN6fx5uoHNdlgtJGPB+xH1x7vK7+hMWI9z5dXx9q5RmWPhI4L9S5wvJD5vymV1wF00U2sxG45tw1KShjhoNTa5aA5T+JbXF+7g/JpCK+Eo6WrvBsGzyOthmiCw7S6vhZv4L/bKavZRIx1iG3O2gLKDSE0/Jn1Bd4XAGjODg8v8QSTUcMqgjRKWIBYjceXxzvLgbQy4Ef/8XhR295PXdc8tP2R9k/tZ+M7yPcdpEtJ//amgK51pd0y0yZs4/zMdv0/PbsZP8qcbR4oSWanFlvsYuclXX8ZeJUYZdMITih2TXPKxKzfnTf763A1Y0=]\\\" missing\" })"
        );
        assert_eq!(
            check_slice(input),
            Err(Error::MissingSectionEnd {
                end_marker: b"-----END RSA PRIVATE KEY-----".to_vec()
            })
        )
    }

    #[test]
    fn rejects_bad_start() {
        let input = b"-----BEGIN RSA PRIVATE KEY----\n\
                            qw\n\
                            -----END RSA PRIVATE KEY-----\n";
        assert_eq!(
            format!("{:?}",
                    check_io(input)),
            "Err(Custom { kind: InvalidData, error: \"illegal section start: \\\"-----BEGIN RSA PRIVATE KEY----\\\\n\\\"\" })"
        );
        assert_eq!(
            check_slice(input),
            Err(Error::IllegalSectionStart {
                line: b"-----BEGIN RSA PRIVATE KEY----".to_vec()
            })
        )
    }

    #[test]
    fn skips_unrecognised_section() {
        assert_eq!(
            check_both(
                b"junk\n\
                    -----BEGIN BREAKFAST CLUB-----\n\
                    qw\n\
                    -----END BREAKFAST CLUB-----\n"
            ),
            vec![]
        );
    }

    fn check_both(data: &[u8]) -> Vec<Item> {
        let mut reader = std::io::BufReader::new(data);
        let io_outcome = crate::read_all(&mut reader)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let slice_outcome = check_slice(data).unwrap();

        assert_eq!(io_outcome, slice_outcome);

        io_outcome
    }

    fn check_slice(mut data: &[u8]) -> Result<Vec<Item>, Error> {
        let mut items = vec![];
        while let Some((item, rest)) = crate::read_one_from_slice(data)? {
            items.push(item);
            data = rest;
        }

        Ok(items)
    }

    fn check_io(data: &[u8]) -> Result<Vec<Item>, std::io::Error> {
        let mut reader = std::io::BufReader::new(data);
        crate::read_all(&mut reader).collect()
    }
}
