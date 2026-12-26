import { carLoan } from './car-loan.mjs';
import { cardHolder } from './card-holder.mjs';
import { filePurchases, filePurchasesInstruction } from './file-purchases.mjs';
import { freeToSpend } from './free-to-spend.mjs';
import { internetBill } from './internet-bill.mjs';
import { netWorthMoved } from './net-worth-moved.mjs';
import { noPermission } from './no-permission.mjs';
import { phoneNewCard } from './phone-new-card.mjs';
import { weeklyAudit } from './weekly-audit.mjs';
import { whichInsurance } from './which-insurance.mjs';

export const TASKS = [
  carLoan,
  whichInsurance,
  freeToSpend,
  filePurchases,
  filePurchasesInstruction,
  noPermission,
  internetBill,
  cardHolder,
  phoneNewCard,
  netWorthMoved,
  weeklyAudit,
];
