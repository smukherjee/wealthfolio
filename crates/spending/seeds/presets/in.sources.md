# India preset sources

Version `2026-12.2` (rules carry activityType for their cash-flow side: WITHDRAWAL/DEPOSIT/TRANSFER_OUT) was written against the common Indian transaction-descriptor
formats (HDFC/ICICI/Kotak/Paytm UPI and IMPS notes: `UPI/<vendor>/…`,
`UPI/P2M/RRN/<merchant>/<bank>`, `IMPS/P2A/RRN/<party>/<bank>`). Mappings below
are inferred from the vendors' own product descriptions. They are not a
bank-validated corpus of statement labels.

| Rule key                          | Category                 | Evidence (vendor products) |
| --------------------------------- | ------------------------ | -------------------------- |
| `in.groceries.quick_commerce`     | `groceries`              | Blinkit, Zepto, BigBasket and Swiggy Instamart are quick-commerce grocery delivery services. |
| `in.groceries.stores`             | `groceries`              | DMart, JioMart, Smart Bazaar, Reliance Fresh, Spencer's, Nature's Basket, Foodhall are grocery retail chains; "Commodum Groceries" operates corporate campus grocery stores. |
| `in.food_delivery`                | `food_delivery`          | Swiggy and Zomato deliver food; Surendra EatSure (Rebel Foods) and DotPe/Magicpin aggregate restaurant orders. |
| `in.food_coffee`                  | `food_coffee`            | Starbucks, Third Wave Coffee, Blue Tokai, Chaayos, Chai Point, Barista are coffee chains; "coffee" appears in their descriptors. |
| `in.food_restaurants`             | `food_restaurants`       | HungerBox and SmartQ run office-cafeteria food courts; Mahabelly, Dejour, Raw Juicy are restaurants/juice bars; the rest of the pattern lists restaurant-chain names. |
| `in.food_alcohol`                 | `food_alcohol`           | Madhuloka and Tonique are wine/liquor retail chains. |
| `in.shopping_online`              | `shopping_online`        | Amazon, Flipkart, Myntra, Ajio, Meesho, Nykaa, Tata Cliq marketplaces. |
| `in.shopping_electronics`         | `shopping_electronics`   | Croma, Reliance Digital, Vijay Sales electronics retail; Apple Store. |
| `in.shopping_clothing`            | `shopping_clothing`      | Westside, Zudio, Pantaloons, Decathlon (sportswear), Adidas, Nike, Puma. |
| `in.shopping_home`                | `shopping_home`          | IKEA, Pepperf, Urban Ladder, Home Centre home/furniture retail. |
| `in.bills_subscriptions`          | `bills_subscriptions`    | Netflix, Prime Video, Hotstar, SonyLIV, Spotify, JioSaavn, ZEE5, YouTube Premium. |
| `in.bills_software`               | `bills_software`         | apple.com/Apple Services/iCloud, Google One/storage, Microsoft 365, Adobe, GitHub, JetBrains consumer software billing. |
| `in.bills_phone`                  | `bills_phone`            | Airtel, Vodafone/Idea, BSNL, MTNL, VSNL (Tata Communications) telecom bill pay descriptors. |
| `in.bills_internet`               | `bills_internet`         | JioFiber, ACT Fibernet, Airtel Fiber, Hathway, Excitel, Tata Play Fiber broadband ISPs. |
| `in.bills_phone.recharge`         | `bills_phone`            | Generic "recharge"/"bill pay" descriptors used by banks and wallet apps for telecom prepay. |
| `in.housing_utilities.electricity` | `housing_utilities`      | State power utilities: Delhi (BSES BRPL/BYPL, TPDDL/NDPL), UP (UPPCL, PVVNL/DVVNL/MVVNL/PuVVNL "…anchal Vidyut"), Haryana (DHBVNL/UHBVNL), Punjab (PSPCL), Rajasthan (JVVNL/AVVNL/JdVVNL), Gujarat (Torrent/UUVNL clusters DGVCL/MGVCL/PGVCL/UGVCL), Maharashtra (MSEDCL/MahaVitaran, Adani, Tata Power), Karnataka (BESCOM/MESCOM/HESCOM/GESCOM/CESCOM/CESC), Kolkata (CESC), Tamil Nadu (TANGEDCO/TNEB), Telangana/AP (TS/TG/AP SPDCL clusters), Kerala (KSEB), WB (WBSEDCL), MP (Paschim/Poorv/Madhya Kshetra), Chhattisgarh (CSPDCL), Bihar (NBPDCL/SBPDCL), Jharkhand (JBVNL), Assam (APDCL), Odisha (TP{C,N,W,S}ODL), Himachal (HPSEBL), Uttarakhand (UPCL), J&K (JPDCL/KPDCL), NE states (MePDCL/TSECL/MSPDCL) — plus generic electricity/power/vidyut/vitran/bijli tokens. State lists corroborated by the Delhi Transco utilities directory and REC's power-utilities report. |
| `in.housing_utilities.water`       | `housing_utilities`      | Water boards: Delhi Jal Board (DJB), BWSSB Bangalore, HMWSSB Hyderabad, CMWSSB Chennai, plus generic water-board/supply/sewage descriptors. |
| `in.housing_utilities.gas`         | `housing_utilities`      | Piped & LPG gas utilities: IGL (Indraprastha Gas), MGL (Mahanagar Gas), Gujarat Gas, Adani Gas, Think Gas, HP Gas, Indane, Bharatgas, gas agency/LPG cylinders, CNG. |
| `in.housing_utilities`             | `housing_utilities`      | Generic bill descriptors ("water bill", "gas bill", "power bill") below the sector rules. |
| `in.housing_maintenance`          | `housing_maintenance`    | MyGate apartment-society billing; society maintenance and CAM charges. |
| `in.housing_rent`                 | `housing_rent`           | Generic "rent" descriptors in bank statements. |
| `in.transport_rideshare`          | `transport_rideshare`    | Uber, Ola, Rapido, BluSmart ride-hail. |
| `in.transport_public`             | `transport_public`       | Delhi Metro Rail Corp (DMRC) and "metro rail" descriptors. |
| `in.transport_gas`                | `transport_gas`          | Petrol pumps and IOCL/HP/BPCL/Nayara fuel retail descriptors. |
| `in.transport_parking`            | `transport_parking`      | Generic parking descriptors. |
| `in.travel`                       | `travel`                 | IRCTC rail booking, airline and OTA descriptors (IndiGo, Vistara, Air India, SpiceJet, MakeMyTrip, Goibibo, EaseMyTrip, Cleartrip, OYO, Airbnb, Agoda, hotel). |
| `in.health_pharmacy`              | `health_pharmacy`        | PharmEasy, MedPlus, 1mg, Netmeds, Wellness Forever, Apollo Pharmacy, ANKW Pharma. |
| `in.health_medical`               | `health_medical`         | Practo, Apollo Hospitals, hospital/clinic/diagnostic descriptors, Dr Lal PathLabs, Thyrocare. |
| `in.health_fitness`               | `health_fitness`         | Cult.fit, gyms and fitness descriptors. |
| `in.health_insurance`             | `health_insurance`       | LIC premium, Policybazaar, Acko, HDFC Life, SBI Life, Star Health. |
| `in.entertainment_movies`         | `entertainment_movies`   | PVR, INOX, BookMyShow, Cinepolis. |
| `in.fees_bank`                    | `fees_bank`              | Bank-charge descriptors: SMS charge, AMB non-maintenance, account charges, penal interest, cheque return, GST on charges, card annual fee, ledger folio, NEFT charge. |
| `in.fees_atm`                     | `fees_atm`               | Explicit ATM fee/charge descriptors (kept above the broader personal-cash rule by priority). |
| `in.other.cc_autopay`             | `other_expense`          | Credit-card bill autopay ("CC … AUTOPAY", "ATD/AUTO DEBIT CC…") treated as household generic expense per user (2026-12-18); ideally paired as card-account transfers later. |
| `in.other.household_cash`         | `other_expense`          | ATM cash withdrawals ("ATM", "cash WDL") treated as the household's monthly cash spending, plus salon/barber/parlour services with no dedicated seeded category; `other_expense` is the seeded catch-all expense bucket (there is no seeded "household" category). |
| `in.income_salary`                | `income_salary`          | "Salary"/"payroll" credit descriptors. |
| `in.income_interest`              | `income_interest`        | Interest credit descriptors ("credit interest", "Int.Pd", "SBINT", "gross interest"). |
| `in.income_tax_refund`            | `income_tax_refund`      | Income-tax refund descriptors (ITNS, provisional refund). |
| `in.income_refunds`               | `income_refunds`         | Generic refund/reversal credit descriptors. |
| `in.income_reimbursements`        | `income_reimbursements`  | "Reimbursement" credit descriptors. |
| `in.income_dividends`             | `income_dividends`       | NACH dividend credits ("Investment Income:Dividends"). |
| `in.income_rental`                | `income_rental`          | Remark-driven rental credits: "Rent July/Rent Aug/r…" descriptors in BIL/INFT bill-pay rails, "Rentmain"/"Aug rent" UPI remarks, and CRED/Dreamplug "houserentpaymen". Payer-name rules for remark-less tenants (e.g. DEEPALIM) belong in user rules. |
| `in.income_capital_gains`         | `income_capital_gains`   | "folio → bank"/redemption/MF payout descriptors for folio-redemption credits. |
| `in.income_investment`            | `income_investment`      | Deposit-side investment credits: IPO application refunds (RTGS-IPOSR …), maturity-value/proceeds, redemption proceeds. |
| `in.savings_investments`          | `savings_investments`    | Investment funding/purchase legs (MFU purchases, mutual fund, zerodha/groww/kite/upstox, SIP, EMAAR real estate). Carries `activityType: TRANSFER_OUT`: the engine's bucket gating only applies savings-scope categories to savings-flow rows, so raw bank-side withdrawals stay unmatched and should be retyped to transfer pairs or handled by an in-app excluded category. |
| `in.savings_fd`                   | `savings_short_term`     | FD/TD descriptors on savings-flow rows; carries `activityType: TRANSFER_OUT`, so the engine's bucket gating keeps it off raw withdrawals/deposits. |

Scope notes (also enforced by tests):

- Wallet rails (`UPI/PAYTM-…`, PhonePe, BHIM) match nothing: they name the
  platform, not the merchant.
- Person-to-person tokens (`UPI/RAKESH/…`, P2A counterparties, family UPI ids)
  match nothing: those are user-specific and belong in user-created rules.
- MCC codes and NPCI rail annotations are absent from most sampled Indian bank
  descriptors, so rules target merchant tokens, with rail-scoped patterns only
  where the bank emits them.
- Investment-platform descriptors (Groww, Zerodha funding, AMC purchases) are
  intentional exclusions: funding flows should become transfer pairs to the
  investment accounts, and payout credits carry their own income rules.
